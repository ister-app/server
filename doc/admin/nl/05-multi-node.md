---
description: "Draai Ister als zelfgehoste mediaserver op meerdere nodes: gedeelde database en broker, werkrouting per directory en helper-nodes voor transcoderen, intro-detectie en ondertitel-extractie."
---

# Multi-node

Eén Ister-deployment kan meerdere servers ("nodes") beslaan. Typische redenen: media verspreid
over machines in verschillende kamers, of een krachtige machine die het transcoderen doet voor
een NAS die de bestanden bewaart. Alle nodes delen **één PostgreSQL-database en één
RabbitMQ-broker**; clients kunnen met elke node praten.

## Het concept

Elke node draait **dezelfde applicatie-image** met dezelfde database-/RabbitMQ-instellingen, en
verschilt alleen in:

- `app.ister.server.name` — uniek per node (deze naam wordt ook gebruikt voor de
  cache-directory-queue van de node, zie hieronder)
- `app.ister.server.url` — hoe clients *en de andere nodes* hem bereiken
- `app.ister.cluster.name` — identiek op elke node
- de `app.ister.disk.directories[n].*`-regels voor de schijven die **deze** node fysiek heeft

Het opstarten valideert de multi-node-configuratie, en een conflict is fataal: een directorynaam
die al door een andere node geclaimd is gooit
`IllegalStateException: Directory <naam> name is already used by an other node` en de node
**start niet**. Sterft een net toegevoegde node dus meteen, kijk dan eerst in zijn log naar deze
melding.

## Hoe werk wordt gerouteerd

De meeste achtergrondqueues zijn **directory-scoped**: de queuenaam bevat de directorynaam
(bijv. `app.ister.server.TranscodeRequested.disk1`), en elke node luistert alleen op de queues
van directories die hij bezit. Als een client dus aan een willekeurige node een stream vraagt,
belandt het transcodeverzoek op de node die het bronbestand heeft — geen gedeeld filesystem
nodig. Dit is ook waarom directorynamen uniek moeten zijn binnen het cluster.

Naast zijn library-directories luistert elke node op één **cache-directory-queue** met de naam
`<serverName>-cache-directory` (aangemaakt bij het opstarten; podcastdownloads lopen er
bijvoorbeeld doorheen zodat de audio in de cache van de juiste node belandt). De routering loopt
over de server*naam*, dus ook `app.ister.server.name` moet cluster-uniek zijn — niet alleen voor
de weergave.

Wanneer node A transcodeert voor een afspeelsessie die node B bedient, pusht A elk voltooid
HLS-segment naar B via `POST /transcode/upload/{id}/{fileName}`, geauthenticeerd met
kortlevende **node-tokens** die de nodes onderling automatisch uitgeven en verversen (elke 12
uur ververst). Je configureert hiervoor niets, behalve correcte `app.ister.server.url`-waarden —
maar die URL's moeten node-naar-node bereikbaar zijn, niet alleen vanuit je browser.

## Helper-nodes

Elke node blijft verantwoordelijk voor zijn eigen directories. Daarbovenop kan een krachtige
node andere nodes **helpen** met de CPU-zware jobfamilies — hij hoeft daarvoor zelf geen media
te bezitten:

| Job | Wat eronder valt |
| --- | --- |
| `TRANSCODE` | HLS-(pre)transcoding |
| `DETECT_SEGMENTS` | intro-/outro-detectie (audio-fingerprinting) |
| `SUBTITLES` | extractie van ingebedde tekstondertitels naar SRT (dvd-/blu-ray-bitmapondertitels vragen geen job: die worden bij het afspelen als plaatjes geserveerd) |

Som de directorynamen op die de helper moet bedienen, en optioneel welke jobs:

```yaml
app:
  ister:
    helper:
      disks:
        - name: server-1-disk1-tv
        - name: server-1-disk1-movies
          jobs: DETECT_SEGMENTS,SUBTITLES
      # standaard jobset voor schijven zonder eigen "jobs" (standaard: alle drie)
      jobs: TRANSCODE,DETECT_SEGMENTS,SUBTITLES
```

De helper consumeert dan **dezelfde queues** als de eigenaar voor die directories, en RabbitMQ
verdeelt het werk bericht voor bericht tussen beide — de snelste node pakt vanzelf het meest. De
helper leest het bronbestand over HTTP van de eigenaar (een download met token en
byte-ranges, zodat seeken goedkoop blijft); intro-detectie schrijft alleen databaserijen, en een
geëxtraheerde ondertitel wordt geüpload naar de cache-directory van de eigenaar, die hem serveert
alsof hij hem zelf gemaakt had. Daarvoor is niets nodig behalve correcte
`app.ister.server.url`-waarden, maar de helper heeft dezelfde tools nodig als elke node (ffmpeg,
mkvextract) — gebruik dezelfde image.

Een eigenaar die zijn eigen CPU helemaal niet aan een jobfamilie wil besteden, kan die volledig
uit handen geven:

```yaml
# op de eigenaarsnode
app:
  ister:
    helper:
      offload-jobs: DETECT_SEGMENTS,SUBTITLES
```

Een helper leest ook de clusterbrede worker-queues mee (metadata, podcast-refresh,
zoekindex) zoals elke node, maar bewaart nooit zelf podcastdownloads: die geeft hij door aan
de node die de libraries bedient, en hij plant zelf geen podcast-refreshes.

Zijn queues voor die jobs worden nog steeds gedeclareerd en gevuld, maar alleen door helpers
geconsumeerd. Draait er geen helper, dan wacht het werk gewoon op de queue (zichtbaar als
queue-diepte op de clusterpagina) — er gaat niets verloren, en er draait niets tot er een helper
verschijnt. Transcoderen voor de eigen cache-directory van de node (podcastdownloads) wordt nooit
uit handen gegeven.

Buiten de drie jobfamilies laat een node met `app.ister.events.disabled`
(`APP_ISTER_EVENTS_DISABLED`, een kommagescheiden lijst event-types zoals
`MOVIE_FOUND,SHOW_FOUND`) die events helemaal liggen. Hetzelfde geldt als bij uit handen geven:
de berichten wachten tot een node ze consumeert, dus zet een event alleen op elke node uit als
iets anders het afhandelt.

Let op de spelling van de `disks[n].name`-waarden: ze worden letterlijk als queuenamen gebruikt.
Het opstarten zoekt elke naam op in de directories van het cluster en logt een **waarschuwing**
voor een naam die hij niet kent (hij faalt niet: de eigenaarsnode kan simpelweg nog niet
draaien). Een verkeerd gespelde naam laat de helper luisteren op een queue waar niemand naar
publiceert.

`app.ister.transcoder.disks[n].name` uit eerdere versies werkt nog (het wordt vertaald naar
helper-schijven met alleen de `TRANSCODE`-job en vervangt, zoals voorheen, de eigen directories
van de node voor het transcoderen) en logt een deprecatiewaarschuwing; verplaats het naar
`app.ister.helper.disks`.

## Een computer die meedoet om te transcoderen

Een helper-node is een volledige node: hij heeft de database nodig, de broker en een adres dat de
andere nodes bereiken. Een desktop heeft dat niet, en heeft het ook niet nodig. Wie bij het
cluster is aangemeld kan vanuit de Girens-desktopapp **de eigen computer** toevoegen (Voorkeuren →
Server → *Deze computer toevoegen voor transcoderen*); vanaf dan draait die computer FFmpeg voor
het cluster zolang de app open is.

Hoe het werkt:

- De app vraagt de node om een plek in het cluster (`POST /computers`) met de login van de
  gebruiker en krijgt een token voor de computer. De computer van een beheerder doet meteen mee;
  die van ieder ander wacht tot een beheerder hem toelaat, onder Serverbeheer in Girens of met
  `POST /computers/{id}/approve`. Verwijderen (`POST /computers/{id}/delete`) maakt het token
  waardeloos.
- De computer vraagt de node daarna om werk (`POST /agent/work`, een verzoek dat de node vasthoudt
  tot er werk is). Elke verbinding wordt **door de computer** gelegd: hij kan achter een
  thuisrouter staan, en heeft geen adres, database of broker nodig.
- De node houdt de hele transcode bij: welke segmenten er moeten komen, waar ze heen gaan, wie er
  kijkt. Alleen het FFmpeg-proces verhuist. Start een pass FFmpeg terwijl er een computer vrij
  is, dan geeft de node hem de lijst met argumenten; de computer leest de bron over HTTP van de
  node (met byte-ranges) en stuurt elk segment terug zodra FFmpeg het af heeft. De pass vindt de
  segmenten in zijn werkmap alsof FFmpeg ernaast had gedraaid.
- Is er geen computer vrij, neemt er binnen twee seconden geen de run aan, of faalt de computer
  vóór zijn eerste segment, dan draait FFmpeg zoals altijd op de node. Een computer die halverwege
  verdwijnt laat die pass mislukken, precies zoals een gecrashte FFmpeg; het volgende verzoek
  start een nieuwe.

Wat een computer **niet** aanneemt, en dus op de node blijft:

- runs die de hardware van de node gebruiken (VAAPI, NVENC): de argumenten noemen zijn apparaten;
- runs die meer lezen dan de bron, zoals ondertitels inbranden;
- runs die een encoder nodig hebben die de FFmpeg van de computer mist — hij vertelt de node welke
  hij heeft;
- alles wat geen transcode-pass is: analyse, intro-detectie, ondertitels uitpakken.

De computer helpt de node waarbij hij is aangemeld. In een cluster van meerdere nodes achter
verschillende adressen neemt hij de FFmpeg-runs van die ene node aan; in een cluster achter één
adres die van de node die antwoordt. De node moet vanaf de computer bereikbaar zijn op het adres
waarop de gebruiker zich aanmeldt, en beide hebben FFmpeg 9 of nieuwer nodig.

Hetzelfde programma is de kant van de computer: `APP_ISTER_MODE=agent` met
`APP_ISTER_AGENT_SERVER` (het adres van het cluster) en `APP_ISTER_AGENT_TOKEN`.
`APP_ISTER_AGENT_RUNS` bepaalt hoeveel FFmpeg-runs hij tegelijk aanneemt (standaard 1),
`APP_ISTER_AGENT_WORKDIR` waar FFmpeg schrijft voordat de segmenten verstuurd worden. Girens zet
dit allemaal; het staat hier voor wie er een wil draaien op een machine zonder de app.

## S3-directories: gekoppelde nodes

Een directory in een S3-bucket ([Objectopslag](10-object-storage.md)) breekt de één-eigenaar-regel
bewust: hij heeft geen eigenaar-node, en elke node die hem opsomt — zelfde naam, zelfde connectie,
zelfde prefix — is eraan *gekoppeld* en leest zijn queues naast de andere. Scannen, analyseren,
transcoderen en streamen van die directory zijn gedeeld werk, dus een node toevoegen is de manier
om capaciteit toe te voegen; helper-regels zijn er niet voor nodig. Staan ook de gedeelde cache- en
transcode-opslag aan, dan wordt de hierboven beschreven segment-push vervangen door publiceren naar
de bucket, waar elke node uit terugleest.

## Uitgewerkt voorbeeld

`docker-compose-nodes-local.yml` in de repository draait een compleet cluster van drie nodes
tegen één database en broker:

- **server-1** — bezit zes directories (series, films en muziek over twee schijven)
- **server-2** — een tweede volwaardige node met eigen schijven
- **helper-1** — geen directories, alleen `app.ister.helper.disks[n]`-regels met de schijven van
  server-1: hij transcodeert voor server-1 en doet diens intro-detectie en ondertitel-extractie, die
  server-1 volledig uit handen geeft (`APP_ISTER_HELPER_OFFLOAD_JOBS`)

Alle drie de nodes hebben in het voorbeeld VAAPI-hardwareversnelling ingeschakeld — transcoderen
kan op elk van hen belanden, dus hardwareversnelling is het configureren waard op elke node die
transcodeert.

Punten om over te nemen: elke node heeft zijn **eigen** `CACHE_DIR`, een eigen gepubliceerde
poort en een `server.url` met een echt LAN-IP (niet `localhost` — de andere nodes moeten hem
bereiken), terwijl `APP_ISTER_CLUSTER_NAME` overal hetzelfde is.

## Operationele opmerkingen

- De clusterpagina in de client (Instellingen → Cluster) toont elke node en zijn gezondheid —
  de snelste "draait alles?"-check.
- Scans, metadata en opschoning draaien per node voor de directories die hij bezit; je start
  `scanLibraries` één keer en elke node pakt zijn eigen deel op.
- Clusterbrede geplande taken (de nachtelijke continue-watching-rebuild, de uurlijkse
  podcast-verversing) vuren op elke node maar draaien één keer: de eerste node die de taak in de
  tabel `scheduled_job_run` claimt zet het werk in de queue, de andere slaan die periode over.
  Niets te configureren; de claim duurt korter dan de cron-periode, dus een node met een iets
  achterlopende klok kan geen periode onbezet laten.
- **Houd de klok van elke node NTP-gedisciplineerd.** Listen-along-clients peilen het
  ongeauthenticeerde `/time`-endpoint om hun klok-offset te meten, en device-presence loopt
  cluster-breed over de status-exchange — omdat clients met elke node kunnen praten, hangt de
  gemeten offset af van welke node antwoordt. Nodes met een afdrijvende klok laten de
  listen-along-synchronisatie wiebelen.
- Voor de interne werking van transcoderen over nodes heen, zie de
  [architectuurdocumentatie](../../architecture/nl/04-transcoding.md).

## Verder lezen

- [Zoeken](06-search-typesense.md) — één Typesense bedient het hele cluster
- [Onderhoud](07-maintenance-and-troubleshooting.md) — caches en taken per node
