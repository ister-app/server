---
description: "Hoe fotolibraries binnen de Ister-server werken: toegang per foto in plaats van per library, de scan en de PHOTO_FILE_FOUND-pijplijn met exiftool en libvips, de tijdlijn-query in buckets, uploads door gebruikers met hash-controle, albums, de prullenbak en de optionele geocoder."
---

# Foto's

`LibraryType.PHOTO` (V55) is het eerste library-type waarvan de inhoud **per gebruiker van
iemand is**. Die ene eigenschap is de reden dat het eigen tabellen, een eigen toegangscheck en een
eigen uploadpad heeft in plaats van mee te liften op de film/aflevering/track-machinerie.

## Datamodel

| Tabel | Wat |
| --- | --- |
| `photo_root_entity` | een map op het eerste niveau van een PHOTO-directory (`anna`, `albums/Zomer 2024`, `""` voor losse bestanden) en van wie die is: `owner_user_entity_id`, `visible_to_all`, of `photo_album_entity_id`. Geen van drieën = niet toegewezen. |
| `photo_asset_entity` | één foto of video (`FileFromPathEntity`): root, map, soort (`IMAGE`/`VIDEO`/`LIVE`), `taken_at` (lokale kloktijd, wat EXIF vastlegt), grootte, `sha256`, cameravelden, coördinaten, plaats, blur-hash, de opgeslagen preview, live-photo-koppelingen, prullenbakstatus. |
| `photo_album_entity`, `photo_album_member_entity`, `photo_album_asset_entity` | albums, hun leden (`VIEWER`/`CONTRIBUTOR`/`MANAGER`; de eigenaar heeft geen rij) en hun inhoud. |
| `photo_favorite_entity` | favorieten per gebruiker. |
| `photo_place_entity` | plaatsen uit de reverse geocoding, één rij per onderscheiden plaats. |
| `photo_device_asset_entity`, `photo_upload_entity` | de boekhouding van de telefoon-backup en lopende uploads. |

Een video heeft daarnaast een `media_file_entity`-rij (`photo_asset_entity_id`), en meer hebben
de ffprobe-analyse en de HLS-pijplijn niet nodig: `/hls/{mediaFileId}` weet niet en hoeft niet te
weten wat de ouder is. Foto's doen niet mee aan play queues, watch status, verder-kijken, ratings
of de Typesense-index — de zoekindex filtert op library-id's en kent geen eigenaar.

## Toegang: per foto, zonder admin-omweg

`PhotoAccessService` (database-module) beslist. Een foto is zichtbaar voor

1. de eigenaar van de root,
2. iedereen met toegang tot de library, als de root `visible_to_all` is,
3. de eigenaar en de leden van elk album waar de foto in zit.

Er is bewust **geen** `isAdmin`-afslag. De lijst-query's dragen dezelfde drie regels in hun SQL
(`PhotoQueryService`), zodat een query alleen kan teruggeven wat de scope de aanroeper laat zien;
er wordt achteraf niets gefilterd.

Aan de REST-kant kreeg `MediaAccessEnforcementFilter` twee takken: `/photo/{assetId}/…` vraagt
`PhotoAccessService.canView`, en een mediafile-pad (`/hls/…`) kijkt eerst of het bestand bij een
foto-asset hoort. Die tweede is wezenlijk: `MediaLibraryResolver.ofMediaFile` vindt voor zo'n
bestand geen library, en een resource zonder library passeert het filter — zonder die tak zou
elke ingelogde gebruiker elke video uit een fotolibrary kunnen streamen.

Weigeren ziet er overal uit als niet-gevonden: null, een lege lijst, een mutatie die niets
veranderde, een 404.

## Scan en verwerking

`PhotoPaths` (database-module, `app.ister.core.photos`) is de hele padgrammatica: de soort op
extensie, de root op het eerste mapniveau (`albums/<naam>` telt als één), de opnamedatum die een
camera in een bestandsnaam schreef. `DirectoryPruner` daalt af in elke niet-verborgen map van een
PHOTO-directory, en `Scanners.forLibrary(PHOTO)` is alleen de fotoscanner — een jpg is daar een
foto, nooit artwork, en een video is nooit een film.

```mermaid
flowchart LR
    scan[FILE_SCAN_REQUESTED] --> PS[PhotoScanner.register]
    upload[upload voltooid] --> PS
    PS -->|rij + root| DB[(photo_asset)]
    PS -->|video| MFF[MEDIA_FILE_FOUND]
    PS --> PFF[PHOTO_FILE_FOUND]
    PFF --> H[HandlePhotoFileFound]
    H -->|exiftool| M[metadata]
    H -->|sha256| M
    H -->|vipsthumbnail / ffmpeg-frame| P[preview in de cache store]
    H --> PL[PHOTO_PLACE_LOOKUP]
    PL --> G[HandlePhotoPlaceLookup → Photon]
```

`PhotoScanner.register` maakt de rij alleen uit het pad en de bestandsattributen (de datum uit
de bestandsnaam of de mtime als voorlopige `taken_at`) en zet `PHOTO_FILE_FOUND` in de wachtrij.
`HandlePhotoFileFound` (disk, per directory) leest het bestand daarna buiten elke transactie en
slaat het resultaat in één korte transactie op:

- **metadata** met `exiftool -j -n` (`ExifToolReader`): één proces per bestand, JSON eruit;
- **hash** — SHA-256 van de bytes;
- **preview** (`PhotoPreviewService`): `vipsthumbnail` decodeert elk formaat naar een rechtop
  gezette sRGB-JPEG van hoogstens `preview-size`, zonder EXIF; bij een video pakt ffmpeg eerst
  een frame. De preview gaat via `CacheStore` (`photos/<id>.jpg`) en de rij verwijst ernaar,
  zodat de cache-opruiming hem laat staan;
- **blur-hash** uit een weergave van 32 px van de preview;
- **live photos**: de foto en het filmpje vinden elkaar op Apple's content identifier, of op
  basisnaam als het filmpje hoogstens 10 s duurt. De helft die het laatst wordt gelezen legt de
  koppeling, dus de scanvolgorde maakt niet uit. Het filmpje krijgt `live_parent_id` en staat
  niet meer los in de lijst. Een Google motion photo is één bestand: `motion_offset`/
  `motion_length` markeren de ingebedde mp4.

Beide programma's draaien bewust **buiten het proces**. Het productie-artefact is een native
image, waar ImageIO alleen werkt via met de hand bijgehouden JNI-hints en HEIC, RAW en EXIF
helemaal niet kent.

Een bestand dat niet te decoderen is eindigt toch als `processed` (zonder preview) — het is een
feit over het bestand, en bij elke herscan opnieuw proberen zou nooit ophouden. Alleen een
programma dat niet te starten is laat het event falen.

`ScannedCache` is nu op pad geïndexeerd. De zombie-opruiming zocht elk gevonden bestand op in een
lijst; dat is kwadratisch en prima voor 5 000 afleveringen, maar niet voor 100 000 foto's. Een
foto geldt pas als "al gescand" wanneer hij `processed` is, zodat een herscan opnieuw probeert wat
een verloren event ongelezen liet.

## Serveren

`PhotoResourceController` (disk), op de node die de directory bedient:

| Endpoint | Wat |
| --- | --- |
| `/photo/{id}/thumb?width=` | gesneden uit de preview via `ImageThumbnailCache`, afgerond op een breedte-bucket (de artwork-buckets plus 1920); zonder breedte de preview zelf |
| `/photo/{id}/full` | volledige resolutie in een formaat dat elke client decodeert: het bestand zelf voor JPEG/PNG/WebP/GIF, een gerenderde JPEG (gecachet naast de thumbnails, opgeruimd bij inactiviteit) voor HEIC, RAW, TIFF |
| `/photo/{id}/original` | het onaangeroerde bestand, als download, met Range |
| `/photo/{id}/motion` | het filmpje van een live photo, met Range |

Alles is per id onveranderlijk, dus de antwoorden dragen `immutable` en een ETag uit de hash.

## Tijdlijn

Een library van 100 000 foto's is niet per offset te pagineren: elke scroll zou een COUNT en een
groeiende OFFSET kosten. `photoTimelineBuckets` geeft een aantal per maand — genoeg voor een
client om de hele scrollbalk in te delen voordat er één foto is geladen — en
`photoTimeline(month)` geeft de foto's van één maand. Mappen, albums, plaatsen, favorieten en de
prullenbak zijn dezelfde twee query's met een andere `PhotoFilterInput`; de kaart gebruikt
`photoMapClusters`, dat coördinaten groepeert op een raster dat met het zoomniveau krimpt.

## Uploads door gebruikers

`PhotoUploadService` / `PhotoUploadController` (`/photo-upload/**`, `hasRole('user')`) delen de
staging en de atomaire verplaatsing met de admin-upload (`LibraryWriteStore`) en niets van het
sessiemodel: één bestand per upload, geïdentificeerd door zijn SHA-256, en de server bepaalt waar
het terechtkomt (`<root>/<jjjj>/<mm>/<naam>`, of `albums/<album>/<naam>`).

- `POST /files` antwoordt `duplicate` als de uploader die inhoud al heeft.
- `chunk?offset=` gaat verder; een chunk op de verkeerde offset is een 409 met de offset waar
  het verder moet. `content` neemt het hele bestand in één request en rondt af — de
  achtergrondoverdracht van een telefoon is één request dat het besturingssysteem vanuit een
  bestand uitvoert.
- `complete` verplaatst het bestand, **hasht het en vergelijkt**, en registreert het pas daarna
  via `PhotoScanner.register`. Bij een verschil wordt het bestand weer verwijderd (422).
- `check` en `verify` zijn de boekhouding van de telefoon (`photo_device_asset_entity`): wat
  niet meer geüpload hoeft, en wat veilig van het apparaat kan.

Een achtergrond-backup kan de JWT van de login niet gebruiken. `POST /photo-upload/token` geeft
een **backup-token** uit: een `StreamTokenEntity` met `backup = true` en een device-id.
`StreamTokenAuthenticationFilter` accepteert het alleen op `/photo-upload/`, en accepteert daar
nooit gewone stream-tokens — een gelekt backup-token leest niets, en een stream-token uploadt
niets.

Foto-uploads stagen in dezelfde map `.ister-upload/` als admin-sessies, onder het id van de
upload; `UploadCleanupScheduler` kent beide, zodat zijn wees-opruiming een lopende foto-upload met
rust laat.

## Prullenbak en opruiming

Weggooien zet `trashed_at`; er wordt niets verwijderd. `PhotoMaintenanceScheduler` (disk, elke
`purge-interval`, op elke node voor de directories waarin die kan schrijven) is de enige code die
het bestand van een foto weghaalt: na de bewaartermijn, of meteen bij `purge_requested` (de
gebruiker leegde de prullenbak). Een GraphQL-mutatie kan dat niet rechtstreeks doen, omdat die
beantwoord kan worden door een node die het bestand niet heeft.

Dezelfde scheduler laat stilgevallen uploads verlopen en zet de optionele periodieke herscan en
de dagelijkse plaats-backfill in de wachtrij (beide één keer per cluster geclaimd via
`ScheduledJobClaimService`).

## Plaatsen

`HandlePhotoPlaceLookup` (worker, globale queue) geeft een foto met coördinaten zijn
`photo_place_entity`. Een foto binnen ~50 m van een foto die al een plaats heeft, neemt die
plaats over zonder verzoek. De geocoder (`PhotonReverseGeocoder`,
`app.ister.photos.geocoder.url`) is optioneel en extern, dus dat hij ontbreekt is nooit een fout:
zonder URL wordt het event geconsumeerd en weggegooid (een controle tijdens het draaien — een
conditionele bean zou uit de native image worden weggebakken), en als hij onbereikbaar is houdt
de foto `place_lookup_at = NULL` voor de dagelijkse backfill in plaats van via retries in de
dead-letter-queue te belanden.

## Tests

`PhotoLibraryIntegrationTest` draait de hele keten tegen PostgreSQL, RabbitMQ en de echte
programma's (scan → metadata → HEIC → live en motion photos → toegang → upload → gedeeld album →
prullenbak → backup-token). De test wordt overgeslagen waar `exiftool` of `vipsthumbnail`
ontbreekt; CI installeert beide.
