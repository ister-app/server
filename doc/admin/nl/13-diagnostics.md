---
description: "Diagnose van een Ister-mediaserver als admin: dead-lettered events, waarom een bestand ontbreekt of niet speelt, node-gezondheid, effectieve configuratie en consistentierapporten."
---

# Diagnose

De hulpmiddelen in dit hoofdstuk beantwoorden "wat ging er mis, en waar?" vanuit de API, zodat je
voor gewone triage geen `kubectl`, `psql` of `rabbitmqctl` nodig hebt. Ze zijn allemaal
**alleen voor admins**.

## Dead-lettered events

Een event waarvan de handler blijft falen belandt in de dead-letter-queue
([Onderhoud en probleemoplossing](07-maintenance-and-troubleshooting.md)). Drie
GraphQL-operaties werken op die queue:

| Operatie | Wat het doet |
| --- | --- |
| `deadLetters(limit)` | Toont de wachtende events, oudste eerst (standaard 100, hooguit 1000): id, eventtype, de queue waarop het faalde, de foutmelding en stacktrace, het tijdstip en de JSON-payload van het event. Lezen verandert niets. |
| `replayDeadLetters(filter)` | Stuurt events terug naar de queue waarop ze faalden. Zonder filter: allemaal. |
| `discardDeadLetters(filter)` | Gooit events definitief weg, bijvoorbeeld events voor media die intussen is verwijderd. Een leeg filter (`{}`) selecteert alles. |

Een filter heeft drie optionele voorwaarden, `ids`, `eventType` (bijvoorbeeld `MovieFoundData`) en
`queue`; een event moet aan elke ingevulde voorwaarde voldoen. Een gebruikelijke ronde:

```graphql
query { deadLetters(limit: 50) { id eventType queue errorMessage occurredAt payload } }

mutation { replayDeadLetters(filter: { eventType: "EpisodeFoundData" }) }

mutation { discardDeadLetters(filter: { ids: ["5d0c…"] }) }
```

Goed om te weten:

- Stacktraces en payloads worden in de lijst afgekapt op 8000 tekens; de queue bewaart het hele
  bericht.
- Events die door een oudere serverversie zijn dead-lettered hebben geen id en geen tijdstip. Ze
  krijgen een hash van hun payload als id, dus twee zulke events met dezelfde payload delen er
  één en worden samen geselecteerd.
- Selectief opnieuw afspelen of weggooien haalt elk wachtend event één keer van de queue en zet
  de events waar niet om gevraagd is achteraan terug, in hun oorspronkelijke volgorde. Draai er
  geen twee tegelijk.
- Een event dat na opnieuw afspelen weer faalt, komt gewoon opnieuw in de dead-letter-queue, met
  een nieuw id.

## Waarom staat dit bestand niet in de library?

`GET /admin/diagnostics/path` volgt één pad van de opslag tot de metadata van het item dat het
is geworden. Het is een REST-aanroep met je admin-bearer-token, net als de upload, en het
verandert niets. Je wijst het bestand op een van drie manieren aan:

| Parameters | Betekenis |
| --- | --- |
| `path=/mnt/films/Painted (2021)/Painted (2021).mkv` | Het pad zoals de server het opslaat (voor S3: `s3://bucket/key`). De library-directory wordt eruit afgeleid. |
| `directoryId=…&path=Painted (2021)/Painted (2021).mkv` | Een pad relatief ten opzichte van één directory. |
| `mediaFileId=…` | Een bestand dat je alleen van id kent, bijvoorbeeld uit een dead letter. |

```bash
curl -G -H "Authorization: Bearer $TOKEN" https://ister.example/admin/diagnostics/path \
     --data-urlencode "path=/mnt/films/Painted (2021)/Painted (2021).mkv"
```

Zo lees je het antwoord:

| Veld | Wat het je vertelt |
| --- | --- |
| `file` | Of het bestand op de opslag staat, de grootte en de wijzigingstijd. Ontbreekt als `storageChecked` `false` is: deze node heeft de directory niet. Vraag het dan aan `servingNodeUrl`. |
| `scan.outcome` | `PICKED_UP`: een scan pakt het bestand op, `scan.scanners` zegt welke scanner en `scan.recognition` wat er uit het pad is gelezen (titel, jaar, seizoen, aflevering, artiest, …). `FOLDER_NOT_SCANNED`: de scan stopt bij de map in `scan.prunedAt`, meestal omdat de naam niet in de indeling uit [Naamconventies](08-naming-conventions.md) past (een showmap zonder jaar, een puntmap). `UNSUPPORTED_FILE`: geen scanner van dit library-type neemt dit soort bestand hier. `GAME_TREE_FILE`: een bestand binnen een PS3- of Steam-game, dat geen eigen rij heeft. Voor een map: `FOLDER_SCANNED` of `FOLDER_NOT_SCANNED`. |
| `rows` | Wat de database voor het pad heeft: de media file (met het aantal streams: `0` betekent dat hij nooit is geanalyseerd), een afbeelding, een ondertitel of NFO, een foto, of een game in mapvorm. Ontbreekt helemaal: geen scan heeft het bestand geregistreerd. |
| `item` | De film, aflevering, track, het boek, het hoofdstuk, de podcastaflevering of de game waar het bestand bij hoort, met één `metadata`-regel per taal en het aantal `images` per type. Een lege `metadata`-lijst betekent dat het ophalen van metadata nooit is gelukt. |
| `deadLetters` | Mislukte events die dit pad of een van de id's hierboven noemen (hooguit 20, uit de eerste 1000 van de queue). |

Veelvoorkomende uitkomsten: `PICKED_UP` zonder `rows` betekent dat het bestand na de laatste scan
is toegevoegd, dus draai `scanLibraries`. `rows` zonder `item.metadata` en met `deadLetters`
betekent dat het ophalen is mislukt; de fout staat in de dead letter. `file.exists: false` met
`rows` betekent dat het bestand is verwijderd of hernoemd en de rij is achtergebleven.

Voor een fotolibrary stopt het antwoord bij de rij: foto's zijn van hun eigenaar, en ook hier
krijgt een admin de inhoud niet te zien.

## Waarom speelt dit bestand niet, of traag?

Twee GraphQL-bronnen laten zien wat de transcoder doet.

**De activiteitensnapshot** (`serverActivitySnapshot`, en live via de subscription
`serverActivity`) heeft drie transcoder-velden:

| Veld | Wat het je vertelt |
| --- | --- |
| `transcodes` | De passes die nu draaien, op elke node: bestand, kwaliteit, `background` (pre-transcoding) of niet, het segment waar hij begon (`startSegment`), het hoogste dat hij afleverde (`lastSegment`) en hoeveel (`segments`). |
| `transcodeCapacity` | Per node: `fileSlotsInUse` van `fileSlots`, het aantal `passThreads`, en `passesWaiting`. Wachtende passes terwijl elk slot bezet is betekent dat de node vol zit: afspelen moet wachten tot een ander bestand klaar is. |
| `endedTranscodes` | De passes die het laatst eindigden (20 per node), nieuwste eerst, met een `outcome` en een `reason`. |

De uitkomsten: `FINISHED` is het normale einde. `STOPPED` betekent dat niemand de uitvoer meer
nodig had; de reden zegt of de kijker wegging, te lang pauzeerde, naar een ander deel van het
bestand ging, of dat de pass te ver vooruit liep. `PREEMPTED` betekent dat hij plaatsmaakte voor
interactief afspelen. `FAILED` draagt de melding van FFmpeg (een timeout, een stilstand, een
onleesbare invoer).

**Eén bestand** is `transcodeState(mediaFileId)`, alleen voor admins:

```graphql
query {
  transcodeState(mediaFileId: "…") {
    nodeName localFiles sharedTmp masterPlaylist legacyTiming viewers
    renditions { rendition seekable done segmentsAdvertised segmentsPresent segmentsShared
                 missing { from to } activeStarts }
    running { nodeName quality startSegment lastSegment }
    ended { nodeName quality outcome reason endedAt }
  }
}
```

De bestandstellingen zijn die van de node die antwoordt (`nodeName`) en, met een gedeelde
tmp-store, van die store (`segmentsShared`). In een multi-node-opstelling zonder zo'n store
vraag je het aan de node waar de player mee praat. Zo lees je het:

- `masterPlaylist: false` en geen renditions: het bestand is hier nooit opgevraagd, of de
  uitvoer is opgeruimd. Er is nog niets mis.
- `missing` somt de stukken op waar een kijker op zou moeten wachten; `activeStarts` laat zien
  of er een pass onderweg is om er een te vullen. Een gat zonder pass en een `FAILED`-regel
  onder `ended` is de fout om naar te kijken.
- `legacyTiming` gevuld: range-passes zijn voor dit bestand uitgezet omdat een pass niet
  uitkwam waar hij moest. Het bestand speelt nog, maar elke pass loopt vanaf het begin, dus ver
  vooruit spoelen is traag. De tekst is de gemeten afwijking.
- `seekable: false` op elke rendition zonder `legacyTiming`: de container of zijn timing staat
  geen passes vanaf halverwege toe (zie de transcoding-instellingen in
  [Configuratie](03-configuration.md)).

## Eén stap opnieuw draaien voor gekozen items

`scanLibraries` slaat elk bestand over dat al een rij heeft, en de refresh-mutaties gooien eerst
weg wat een item heeft. `republishEvent(eventType, ids)` doet geen van beide: het publiceert één
event opnieuw voor de items die je noemt, en de handler draait zoals voor een nieuw gevonden item.

```graphql
mutation {
  republishEvent(eventType: EPISODE_FOUND, ids: ["…", "…"]) { published notFound unsupported }
}
```

| `eventType` | De id's zijn | Wat er opnieuw draait |
| --- | --- | --- |
| `MOVIE_FOUND`, `SHOW_FOUND`, `EPISODE_FOUND` | film-, show-, aflevering-id's | Het ophalen bij TMDB: metadata per taal, artwork, credits. |
| `PERSON_FOUND`, `ALBUM_FOUND` | persoon-, album-id's | Het ophalen bij MusicBrainz en Wikipedia. |
| `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `GAME_FOUND` | boek-, stripreeks-, game-id's | Het ophalen bij Open Library, Wikidata of de game-metadata. |
| `MEDIA_FILE_FOUND` | media-file-id's | De analyse van het bestand: streams, duur, crop, ingebedde ondertitels; de tags van een audiobestand; de inhoud van een epub of striparchief. |
| `DETECT_SEGMENTS` | seizoen-id's | Intro- en outro-detectie voor het seizoen. |

Hooguit 1000 id's per aanroep. Het antwoord telt wat er is gepubliceerd (`published`), somt de
id's op die geen rij hebben (`notFound`, daarvoor wordt niets gepubliceerd) en de id's waarvan
de rij zo'n event niet heeft (`unsupported`: een bestand van een game, een gedownloade
podcastaflevering, een seizoen zonder bestanden).

De item-events zetten ook een update van de zoekindex voor het item in de wachtrij. Het werk
zelf is asynchroon: volg het in de activiteitenweergave, en kijk in de dead letters als een item
blijft zoals het was. Waar je de id's vindt: de pad-diagnose hierboven geeft de media-file- en
item-id van een pad, en de id van elk item staat in de URL van zijn detailpagina in de player.

## Node-gezondheid en effectieve configuratie

**Wat elke node over zichzelf meldt** staat in `nodeInfo` van de activiteitensnapshot
(`serverActivitySnapshot { nodes { nodeName nodeInfo { … } } }`), naast host, uptime en
schijfruimte:

| Veld | Wat het je vertelt |
| --- | --- |
| `version` | De build die de node draait. Twee nodes op verschillende versies na een deploy zie je hier. |
| `ffmpegMajorVersion` | De FFmpeg van de node. Onder 9 (of `-1`, niet herkenbaar) start de node alleen met de versiecontrole uitgezet, en dan loopt elke transcode-pass vanaf het begin van het bestand. |
| `dbPool` | De database-connectionpool: `active`, `idle` en `waiting` van `max` toen de node zich het laatst meldde, plus `peakActive` en `peakWaiting` sinds de melding daarvoor. Een `peakWaiting` boven nul betekent dat requests op een connectie moesten wachten: de pool was uitgeput. Verhoog `DB_POOL_SIZE`, of zoek wat de connecties vasthoudt (bijvoorbeeld veel helper-downloads tegelijk). |

**Clusterbrede scheduled jobs** (die één keer voor alle nodes draaien, zoals de nachtelijke
continue-watching-rebuild en de podcast-refresh) staan in `scheduledJobRuns { name lastRunAt }`.
Een job die ontbreekt heeft nooit gedraaid; een job waarvan de laatste run lang geleden is, wordt
door geen enkele node geclaimd.

**De configuratie waar een node echt mee draait** is `GET /admin/config` op die node, met je
admin-bearer-token:

```bash
curl -H "Authorization: Bearer $TOKEN" https://node-1.example/admin/config
```

Het antwoord somt elke `app.ister.*`-instelling op en de verbindingsinstellingen (database-URL,
RabbitMQ-host, OIDC-issuer), elk met de opgeloste `value` en de `source` waar die vandaan komt:
de naam van een YAML-bestand, `systemEnvironment` voor een omgevingsvariabele,
`systemProperties` voor een `-D`-vlag. Zo controleer je een override: als je een variabele zet
en de source nog steeds het YAML-bestand noemt, heeft de variabele het proces niet bereikt, of
de naam is niet die welke de instelling leest. Wachtwoorden, secrets, tokens en keys worden als
`******` getoond, en ook een wachtwoord binnen een URL.

Eén beperking om te onthouden: in de native image liggen een paar schakelaars vast op het moment
dat de image wordt gebouwd: alles wat bepaalt of een onderdeel überhaupt bestaat, bijvoorbeeld
`spring.threads.virtual.enabled`. Zo'n waarde wordt getoond zoals geconfigureerd, maar hem
tijdens het draaien wijzigen heeft geen effect.

## Wat is er onvolledig in de library?

`consistencyReport(check, libraryId, limit)` somt op wat een scan en metadata-fetch onvolledig
hebben gelaten. `total` telt elke bevinding; `items` bevat de eerste `limit` (standaard 100,
hoogstens 1000), elk met `type`, `id`, `title` en soms een `detail`. Laat `libraryId` weg om naar
alle libraries te kijken.

```graphql
{ consistencyReport(check: ITEMS_WITHOUT_METADATA, limit: 50) { total items { type id title detail } } }
```

| Check | Vindt | Wat je eraan doet |
| --- | --- | --- |
| `ITEMS_WITHOUT_METADATA` | Films, series, afleveringen, albums en boeken zonder enige metadata: de fetch is nooit gelukt, of vond geen match. | Controleer de naam tegen de [naamconventies](04-libraries-and-media-layout.md), zoek een dead letter, en dan `refreshMetadata` of `republishEvent` voor die id's. |
| `ITEMS_WITHOUT_ARTWORK` | Films, series, albums en boeken zonder één afbeelding. | Hetzelfde: een metadata-refresh haalt ook artwork op. |
| `MEDIA_FILES_WITHOUT_STREAMS` | Film- en afleveringsbestanden waarvan de analyse nooit is afgerond; `detail` is het pad. Zo'n bestand kan niet worden afgespeeld. | De volgende libraryscan vraagt opnieuw om de analyse (één keer per bestand tot de server herstart). Meteen: `republishEvent(eventType: MEDIA_FILE_FOUND, ids: […])`; faalt het opnieuw, dan is het bestand waarschijnlijk beschadigd, en de dead letter zegt waarom. |
| `DUPLICATE_TMDB_IDS` | Films of series die een TMDB-id delen met een andere in dezelfde library; `detail` noemt het id. | Twee mappen voor één titel: hernoem de mappen of voeg ze samen. (Twee films worden automatisch samengevoegd zodra de tweede wordt gematcht; wat hier overblijft is gematcht voordat dat bestond, of is een serie.) |

Foto-libraries zitten niet in deze rapporten: hun inhoud is van hun eigenaren.

## Wat vonden de onderhoudsjobs?

`maintenanceRuns` geeft de uitkomst van de laatste run van elke onderhoudsjob per directory,
zodat je niet in het log van de node die hem draaide hoeft te zoeken:

```graphql
{ maintenanceRuns { job directoryName nodeName ranAt dryRun affected bytes kept examples error } }
```

| Job | `affected` | `kept` |
| --- | --- | --- |
| `CACHE_CLEANUP` | Bestanden in de cache-directory waar geen rij naar verwijst. Met `dryRun: true` zijn ze alleen geteld; `bytes` is wat het verwijderen vrijmaakt. | Bestanden waarnaar verwezen wordt, of die te jong zijn om te beoordelen. |
| `MISSING_FILES` | Rijen (mediabestanden, afbeeldingen, ondertitels en andere bestanden) van een library-directory waarvan het bestand niet meer op de opslag staat. | Rijen waarvan het bestand er is. |

| `SCHEDULED_TASK` | Niets: deze rij zegt dat een geplande job met een exception eindigde. `directoryName` bevat de job (`Class.method`) en `error` de fout met de onderliggende oorzaak. De eerste run die weer slaagt wist de fout. | Niets. |

Een `SCHEDULED_TASK`-rij met een `error` is een job die op die node zijn werk niet doet: een
opschoning, een verversing of een controle die stilletjes is gestopt. Kijk er na elke upgrade
even naar.

`examples` noemt tot vijftig van de betrokken paden. Zo beoordeel je de cache-opschoning voordat
je de dry-run uitzet ([Onderhoud](07-maintenance-and-troubleshooting.md)): kijk na een nacht
naar `affected`, `bytes` en de voorbeelden.

**De controle op ontbrekende bestanden** draait wekelijks (zondag 05:00,
`MISSING_FILES_CHECK_CRON`; `-` zet de planning uit) op de node die de directory heeft, en je
kunt hem voor één directory starten:

```bash
curl -X POST -H "Authorization: Bearer $TOKEN" \
  "https://node-1.example/admin/diagnostics/missing-files?directoryId=<directory-id>"
```

De aanroep komt direct terug (`{"started": true}`); de uitkomst verschijnt in `maintenanceRuns`
zodra de controle klaar is. Hij moet naar een node die de opslag van de directory heeft, anders
antwoordt die 400. De controle **rapporteert alleen, hij verwijdert niets**: een met de hand
hernoemd bestand laat een rij achter die een scan niet opruimt, en wat je met zo'n rij doet
beslis je zelf. Is de hele directory onbereikbaar (een schijf die niet gemount is), dan meldt de
run dat als zijn `error` in plaats van elk bestand ontbrekend te noemen.
