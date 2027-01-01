---
description: "Hoe het RabbitMQ-eventsysteem van Ister werkt: het Handle-contract, EventType versus MessageQueue, queues per directory, retries en dead-lettering."
---

# Eventsysteem

Alles wat significant is, loopt asynchroon via RabbitMQ. Een trigger (API-call, scheduler, scan)
roept `MessageSender.send()` aan, die het event naar zijn queue routeert; een
`Handle<T>`-implementatie in `disk/`, `worker/`, `search/` of `transcoder/` consumeert het, doet
zijn werk en kan verdere events versturen. Het [volledige eventoverzicht](../diagrams/event-overview.md)
laat zien hoe de belangrijkste triggers uitwaaieren over de handlers.

## Het `Handle<T>`-contract

`Handle<T extends MessageData>` (core-module) is de centrale interface. `handles()` geeft het
`EventType` terug dat de handler bezit; de standaard-`listener()` gooit een
`IllegalArgumentException` voor elk bericht waarvan het `eventType`-veld niet overeenkomt voordat
er naar `handle()` gedispatcht wordt — zo'n bericht belandt dus na de retries op de
dead-letter-queue. Handlers zijn gewone Spring-beans met een `@RabbitListener` op hun queue.

**Geen Hibernate-sessie op listener-threads.** RabbitMQ-listener-threads hebben geen open sessie,
dus lazy navigeren over associaties gooit een `LazyInitializationException`. Handlers moeten wat ze
nodig hebben expliciet laden met repository-queries (fetch joins of speciale finder-methodes),
nooit door entity-grafen af te lopen.

## Twee enums, haal ze niet door elkaar

- **`EventType`** (`database/.../enums/EventType.java`) is het logische berichttype — de bron van
  waarheid voor welke soorten events er bestaan (35 waarden). `Handle.handles()` geeft er één terug.
- **`MessageQueue`** (`core/.../MessageQueue.java`) bevat de **basisnamen** van de queues.
  `MessageSender` mapt een event naar zijn queue.

Queue-namen volgen `app.ister.server.<Event>[.<scope>]`, waarbij de scope een directorynaam of
nodenaam is, of ontbreekt bij globale queues. Het event-deel is **PascalCase** — de echte queues
heten `app.ister.server.MediaFileFound`, `app.ister.server.TranscodeRequested.<dirNaam>` enzovoort
(zie `MessageQueue.java`) — handig om te weten wanneer je in de RabbitMQ-management-UI grept. Die
scoping is wat werk routeert naar de node die de bestanden bezit: elke node declareert en
beluistert alleen de queues van zijn eigen directories.

## Retries en dead-lettering

Mislukte listeners proberen het opnieuw met exponentiële backoff
(`spring.rabbitmq.listener.simple.retry.*` in `core.yaml`: 3 pogingen, 2s beginInterval,
multiplier 2). Na de laatste mislukking verplaatst een `RepublishMessageRecoverer` het bericht naar
de **`app.ister.server.dead-letter`**-queue, met de exceptie bewaard in de message-headers
(`RabbitReliabilityConfig`). Mislukkingen die er bij een volgende poging precies zo uitzien (een
verplichte kolom die leeg blijft, een antwoord dat de client niet kan parsen, een bericht met het
verkeerde eventtype) slaan de retries over en gaan meteen naar de dead-letter-queue
(`RabbitReliabilityConfig.isRetryable`); unique-key-races tussen parallelle handlers worden wél
herhaald, de tweede poging vindt de rij. Twee soorten mislukkingen bereiken de queue helemaal
niet. Een handler die faalt omdat de **database onbereikbaar** is (er kon geen connectie geopend
worden, of de gebruikte viel weg) wordt binnen dezelfde poging opnieuw gedraaid na 10, 20, 30, 40
en 50 seconden (`HandlerPatience`, aangeroepen vanuit `Handle.listener`): een herstart of
failover van de database duurt langer dan de zes seconden van de retries, en met het event is
niets mis. Op een metadata-provider die antwoordt dat hij **te druk** is
(`ProviderBusyException`: een 503 of 429 van MusicBrainz, ook na drie snelle pogingen) wordt op
dezelfde manier gewacht; is hij daarna nog te druk, dan gaat het event zonder verdere retries naar
de dead-letter-queue, zodat het zichtbaar is en opnieuw verstuurd kan worden. Een handler die deze
fout kan geven opent zijn transactie binnen `handle`, zodat er tijdens het wachten geen
databaseconnectie bezet is. Op een *onbereikbare* metadata-provider of zoekserver wordt niet
gewacht: die kan uren wegblijven en zou zijn queue ophouden. En een mislukt **periodiek** event
(`PRE_TRANSCODE_RECENTLY_WATCHED`) wordt met een waarschuwing weggegooid, omdat de scheduler
binnen enkele minuten het volgende stuurt. De recoverer stempelt het bericht ook met een id en een
tijdstip (`x-ister-dead-letter-id`, `x-ister-dead-lettered-at`). `DeadLetterService` is de
admin-kant: `deadLetters` toont de queue door de berichten zonder ack op te halen en ze met
requeue te weigeren (er wordt niets geconsumeerd), `replayDeadLetters(filter)` stuurt alles of
een selectie terug naar de oorspronkelijke queue, `discardDeadLetters(filter)` gooit een selectie
weg, en `deadLetterCount` toont hoeveel er wachten. Een selectieve run ontvangt elk wachtend
bericht één keer en zet de berichten waar niet om gevraagd is terug: de queue blijft de enige
administratie, er is geen tabel. De admin-mutation `republishEvent(eventType, ids)`
(`EventRepublishService`) publiceert een van de item-events, `MEDIA_FILE_FOUND` (via
`MediaFileAnalysisEvents`, de bouwer die de upload deelt en die voor zo'n bestand het audio-,
epub- of comic-event kiest) of `DETECT_SEGMENTS` opnieuw voor bestaande rijen; een id zonder rij
wordt teruggemeld in plaats van gepubliceerd, omdat zijn handler alleen maar kan dead-letteren.
Recente mislukkingen voeden ook de `RecentFailuresBuffer` voor de
status-subscriptions ([hoofdstuk 5](05-continue-watching-and-status.md)). De e2e van de Helm-chart
faalt op elk dead-lettered event — daarom moet elke externe call achter een configureerbare
base-URL zitten.

## Queue-scoping

| Scope | Events |
| --- | --- |
| **Node** `.{nodeName}` | `PERSON_FOUND`, `ALBUM_FOUND` — de node-gescopete sends (`MessageSender`) die de **disk**-handlers bereiken op de node met de bestanden (herparse van artiest-/album-`.nfo` en map-artwork); de onderhoudsflows dispatchen ze via `worker/.../FoundEventDispatcher`. Dezelfde events hebben óók globale sends voor de verrijkingshandlers van de worker (zie hieronder). |
| **Directory** `.{dirName}` | `NEW_DIRECTORIES_SCAN_REQUEST`, `FILE_SCAN_REQUESTED`, `MEDIA_FILE_FOUND`, `AUDIO_FILE_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `PHOTO_FILE_FOUND`, `SUBTITLE_FILE_FOUND`, `IMAGE_FOUND`, `NFO_FILE_FOUND`, `UPDATE_IMAGES_REQUESTED`, `ANALYZE_DATA` (disk), `DETECT_SEGMENTS`, `SUBTITLE_EXTRACT_REQUESTED`, `PRE_TRANSCODE_RECENTLY_WATCHED`, `TRANSCODE_REQUESTED`, `TRANSCODE_PASS_REQUESTED`, en `GAME_FOUND` van een PS3-game (vanaf de globale queue doorgestuurd door een node die de bestanden niet kan lezen) |
| **Globaal** | `SHOW_FOUND`, `EPISODE_FOUND`, `MOVIE_FOUND`, `PERSON_FOUND` (worker), `ALBUM_FOUND` (worker), `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `GAME_FOUND`, `PHOTO_PLACE_LOOKUP`, `PODCAST_REFRESH_REQUESTED`, `CONTINUE_WATCHING_REBUILD_REQUESTED`, `ANALYZE_DATA` (worker), `METADATA_BACKFILL_REQUESTED`, `SEARCH_INDEX_REQUESTED`, `SEARCH_REINDEX_REQUESTED` |
| **Cache-directory** `.{nodeName}-cache-directory` | `PODCAST_EPISODE_DOWNLOAD_REQUESTED` bestaat **alleen** met deze suffix (de download landt op de disk van die node). Daarnaast krijgt bijna elke directory-gescopete queue óók een cache-directory-variant: `DiskQueueNamingConfig` voegt er één toe voor elk van zijn queues (`FILE_SCAN_REQUESTED`, `MEDIA_FILE_FOUND`, `AUDIO_FILE_FOUND`, `IMAGE_FOUND`, `SUBTITLE_FILE_FOUND`, `NFO_FILE_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `UPDATE_IMAGES_REQUESTED`, `ANALYZE_DATA`, `DETECT_SEGMENTS`, `SUBTITLE_EXTRACT_REQUESTED`, `PRE_TRANSCODE_RECENTLY_WATCHED`, …), en `TranscoderQueueNamingConfig` doet hetzelfde voor de transcode-queues — gedownloade podcastafleveringen staan in de cache-directory en moeten door dezelfde pipelines. |

`PRE_TRANSCODE_RECENTLY_WATCHED` krijgt de **directorynaam** als suffix: `PreTranscodeScheduler`
(worker) stuurt één event per geconfigureerde directory (`WorkerDiskConfig`, dat
`app.ister.disk.directories` leest), en de disk-module beluistert de bijbehorende queues
(`DiskQueueNamingConfig.getPreTranscodeRecentlyWatchedQueues`).

**Helper-geschikte families.** Alle directory-gescopete namen komen uit één core-component,
`DirectoryQueueNames`: `queues(base)` is de set eigen directories plus de cache-directory van de
node (eigenaar-only events, ze hebben het bestand op lokale schijf nodig), en
`queues(base, HelperJob)` is dezelfde set mín de eigen directories wanneer de eigenaar de job in
`app.ister.helper.offload-jobs` zet, plús elke `app.ister.helper.disks[n]`-regel die voor die job
geconfigureerd is. Drie families lopen via de tweede vorm — `TRANSCODE` (`TRANSCODE_REQUESTED`,
`TRANSCODE_PASS_REQUESTED`), `DETECT_SEGMENTS` en `SUBTITLES` (`SUBTITLE_EXTRACT_REQUESTED`) —
zodat een helper-node de queues van de eigenaar als competing consumer meeleest en de bron via
`MediaFileInputResolver` leest (lokaal pad, of de getokeniseerde `/mediaFile/{id}/download` van de
eigenaar, die byte-ranges serveert). De cache-directory-queue wordt altijd door de eigenaar zelf
geconsumeerd, ook bij offloaden. Het verouderde `app.ister.transcoder.disks` wordt vertaald naar
helper-schijven met de `TRANSCODE`-job.

**Een event aan een andere node laten.** `app.ister.events.disabled` (een lijst `EventType`-namen,
`APP_ISTER_EVENTS_DISABLED`) zorgt dat de listener-containers van die events op deze node niet
starten (`DisabledEventsConfig`, dat een container herkent aan de basisnaam van zijn queues,
`MessageQueue.baseName`). De queues worden nog steeds gedeclareerd en gevuld, dus de berichten
wachten op een node die ze wel consumeert. Het is de algemene vorm van `offload-jobs`: elk event,
niet alleen de drie helper-families, en zo neemt een handler uit een andere implementatie een
event over in een draaiend cluster.

**Het berichtformaat is een interface.** Een bericht is de JSON van zijn klasse in
`app.ister.core.eventdata`, met de klassenaam in de header `__TypeId__`; `null`-velden worden
geschreven, onbekende velden worden bij het lezen genegeerd. `contract/golden/wire/` bevat elk
bericht zoals de converter het schrijft en `EventWireFormatTest` (worker) faalt op een verschil,
omdat een node van een oudere versie, of van een andere implementatie, dezelfde bytes leest.

## Handler-referentie

| Handler | Module | Ontvangt | Verstuurt |
| --- | --- | --- | --- |
| `HandleNewDirectoriesScanRequested` | disk | `NEW_DIRECTORIES_SCAN_REQUEST` | `FILE_SCAN_REQUESTED` |
| `FileScanRequestedHandle` | disk | `FILE_SCAN_REQUESTED` | `MEDIA_FILE_FOUND` / `AUDIO_FILE_FOUND` / `EPUB_FILE_FOUND` / `COMIC_FILE_FOUND` / `PHOTO_FILE_FOUND` / `IMAGE_FOUND` / `NFO_FILE_FOUND` / `SUBTITLE_FILE_FOUND` |
| `HandleMediaFileFound` | disk | `MEDIA_FILE_FOUND` | `IMAGE_FOUND`, `DETECT_SEGMENTS` (per seizoen, na commit; wacht zolang een upload-sessie naar de directory actief is — het sessie-einde publiceert het dan), `SUBTITLE_EXTRACT_REQUESTED` (één per ingebedde ondertitelstream, na commit) |
| `HandleDetectSegments` | disk | `DETECT_SEGMENTS` | `DETECT_SEGMENTS` (intro-/outro-detectie per seizoen, in chunks verwerkt — de handler zet zichzelf opnieuw in de queue voor de volgende chunk en nog één keer als slotronde, omdat een aflevering die tijdens het seizoensslot geanalyseerd werd haar eigen event kwijt was; helper-geschikt) |
| `HandleSubtitleExtractRequested` | disk | `SUBTITLE_EXTRACT_REQUESTED` | — (extraheert één tekstondertitelstream naar een SRT in de cache-directory van de eigenaar, en uploadt hem wanneer het op een helper draait; helper-geschikt) |
| `HandleAudioFileFound` | disk | `AUDIO_FILE_FOUND` | `IMAGE_FOUND` (track- óf chapter-gebonden, per library-type) |
| `HandleEpubFileFound` | disk | `EPUB_FILE_FOUND` | `IMAGE_FOUND` |
| `HandleComicFileFound` | disk | `COMIC_FILE_FOUND` | `IMAGE_FOUND` (geëxtraheerde cover) |
| `HandleSubtitleFileFound` | disk | `SUBTITLE_FILE_FOUND` | — |
| `HandleImageFound` | disk | `IMAGE_FOUND` | — |
| `HandleNfoFileFound` | disk | `NFO_FILE_FOUND` | — |
| `HandleUpdateImagesRequested` | disk | `UPDATE_IMAGES_REQUESTED` | `UPDATE_IMAGES_REQUESTED` (volgende chunk) |
| `HandleAnalyzeDataDisk` | disk | `ANALYZE_DATA` | `MEDIA_FILE_FOUND` / `AUDIO_FILE_FOUND` / `NFO_FILE_FOUND` |
| `HandlePreTranscodeRecentlyWatched` | disk | `PRE_TRANSCODE_RECENTLY_WATCHED` | `TRANSCODE_REQUESTED`, `MEDIA_FILE_FOUND` (voor bestanden zonder geanalyseerde streams) |
| `HandlePersonFound` | disk | `PERSON_FOUND` (node-gescopete queue) | `NFO_FILE_FOUND` |
| `HandleAlbumFound` | disk | `ALBUM_FOUND` (node-gescopete queue) | `NFO_FILE_FOUND`, `FILE_SCAN_REQUESTED` (heringest van lokale albumartwork zoals `cover.jpg`) |
| `HandlePodcastEpisodeDownloadRequested` | disk | `PODCAST_EPISODE_DOWNLOAD_REQUESTED` | `AUDIO_FILE_FOUND` (op de cache-dir-queue → ffprobe + HLS-pregeneratie) |
| `MetadataBackfillHandle` | worker | `METADATA_BACKFILL_REQUESTED` | `SHOW_FOUND`, `EPISODE_FOUND`, `MOVIE_FOUND`, `PERSON_FOUND`, `ALBUM_FOUND`, `AUDIO_FILE_FOUND`, `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `NFO_FILE_FOUND` |
| `AnalyzeDataHandle` | worker | `ANALYZE_DATA` | cascade per entiteitstype |
| `HandleShowFound` | worker | `SHOW_FOUND` | `IMAGE_FOUND` (+ cast credits direct in de database) |
| `HandleEpisodeFound` | worker | `EPISODE_FOUND` | `IMAGE_FOUND` (+ cast/guest-star credits direct in de database) |
| `MovieFoundHandle` | worker | `MOVIE_FOUND` | `IMAGE_FOUND` (+ cast credits direct in de database) |
| `HandlePersonFound` | worker | `PERSON_FOUND` (globale queue) | — |
| `HandleAlbumFound` | worker | `ALBUM_FOUND` (globale queue) | `IMAGE_FOUND` |
| `HandleBookFound` | worker | `BOOK_FOUND` | `IMAGE_FOUND` (Open Library-cover, alleen als er nog geen is) |
| `HandleGameFound` | worker | `GAME_FOUND` | `IMAGE_FOUND` (PS3-`ICON0.PNG`-cover / Steam-CDN-cover + -achtergrond, alleen als er nog geen is), `SEARCH_INDEX_REQUESTED` |
| `HandlePhotoFileFound` | disk | `PHOTO_FILE_FOUND` | `PHOTO_PLACE_LOOKUP` (een foto met coördinaten, alleen als er een geocoder is ingesteld) |
| `HandlePhotoPlaceLookup` | worker | `PHOTO_PLACE_LOOKUP` | — |
| `HandleComicSeriesFound` | worker | `COMIC_SERIES_FOUND` | `IMAGE_FOUND` (Wikipedia-thumbnail, alleen zonder lokale artwork) |
| `HandlePodcastRefreshRequested` | worker | `PODCAST_REFRESH_REQUESTED` | `IMAGE_FOUND` (feed-cover), `PODCAST_EPISODE_DOWNLOAD_REQUESTED` (nieuwste N) |
| `HandleContinueWatchingRebuildRequested` | worker | `CONTINUE_WATCHING_REBUILD_REQUESTED` | — |
| `HandleTranscodeRequested` | transcoder | `TRANSCODE_REQUESTED` | `TRANSCODE_PASS_REQUESTED` |
| `HandleTranscodePassRequested` | transcoder | `TRANSCODE_PASS_REQUESTED` | — |
| `HandleSearchIndexRequested` | search | `SEARCH_INDEX_REQUESTED` | — (upsert/delete in Typesense) |
| `HandleSearchReindexRequested` | search | `SEARCH_REINDEX_REQUESTED` | — (volledige rebuild + alias-swap) |

**Publiceren na commit.** Handlers die rijen verwijderen of schrijven en daarna een event sturen
dat naar die rijen wijst, moeten publiceren via `AfterCommitPublisher.publishAfterCommit` (core;
`ServerEventService` gebruikt hem voor elk `create*FoundEvent`): de consumer draait vaak binnen
milliseconden en zou anders de pre-commit-toestand lezen — bijvoorbeeld een album-found-consumer
die image-rijen ziet staan die de analyse-transactie op het punt staat te verwijderen, en daarom
de cover-refetch overslaat. De wrap zit bewust op de call sites en niet in `MessageSender`:
meerdere handlers registreren zelf al after-commit-callbacks, en een synchronization die vanuit
een `afterCommit`-callback geregistreerd wordt, wordt nooit meer aangeroepen — berichten zouden
dan stil verloren gaan.

`SEARCH_INDEX_REQUESTED` wordt op veel plekken verstuurd: `ServerEventService.createXFoundEvent`
(bij creatie), `MetadataSave` (TMDB), de MusicBrainz- en NFO-handlers, audio-tag-saves (inclusief
`action=DELETE` bij track-dedup) en metadata-deletes — zie [hoofdstuk 6](06-search.md).
