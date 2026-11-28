---
description: "Fotolibraries in Ister: persoonlijke foto's per gebruiker, automatische backup vanaf een telefoon, gedeelde albums, de prullenbak, ondersteuning voor HEIC en RAW, en de optionele kaart en plaatsnamen via een HomeMaps- (Photon-)server."
---

# Foto's

Een `PHOTO`-library bevat de foto's en video's die mensen met een camera of telefoon hebben
gemaakt. Ze verschilt op één punt van elk ander library-type, en dat punt bepaalt de rest: **de
inhoud is persoonlijk**. Een filmlibrary is voor iedereen die hem mag zien hetzelfde; een foto is
van één gebruiker, en anderen zien hem alleen als hij in een map staat die met iedereen is
gedeeld, of in een album waarvan ze lid zijn.

De **rol `admin` is geen uitzondering**. Een beheerder richt de library in en bepaalt welke map
van wie is, maar ziet andermans foto's niet in de player. (Wie shell-toegang tot de schijf heeft,
kan de bestanden uiteraard lezen; het gaat hier om wat de applicatie toont.)

## Inrichten

```yaml
app:
  ister:
    disk:
      libraries:
        - name: photos
          type: PHOTO
      directories:
        - name: photo-disk
          path: /media/photos
          library: photos
```

Het serverproces (UID 1000 in beide Docker-images) moet in de directory kunnen **schrijven**:
uploads van telefoons komen daar terecht. Een S3-directory werkt ook, zie
[Objectopslag](10-object-storage.md).

Twee externe programma's lezen de bestanden. Beide Docker-images bevatten ze; bij een installatie
zonder container moeten ze op het `PATH` staan van de node die de directory beheert:

| Programma | Waarvoor |
| --- | --- |
| `exiftool` | opnamedatum, camera, lens, coördinaten, de lengte van een video, live-photo-kenmerken |
| `vipsthumbnail` (libvips) | decodeert elk formaat naar de JPEG waar de thumbnails uit worden gesneden: JPEG, PNG, WebP, GIF, TIFF, HEIC/AVIF (via libheif) en camera-RAW (via LibRaw) |

RAW decoderen vraagt libvips 8.17 of nieuwer. De native image (Fedora) heeft die; de JVM-image
(Ubuntu) levert een oudere libvips, waarmee RAW-bestanden wel met hun metadata in de lijst staan
maar zonder beeld.

## Mappen en van wie ze zijn

Er is geen naamgevingsschema: elke map wordt gescand, en wat een bestand is volgt uit de
extensie. Alleen het **eerste mapniveau** heeft een betekenis — dat is de eenheid van eigendom:

```
/media/photos/
  anna/                 → één fotomap, van degene aan wie de beheerder hem toewijst
    2024/05/IMG_0001.HEIC
    scans/oma.tif
  familiearchief/       → een andere map, bijvoorbeeld gedeeld met iedereen
  albums/
    Zomer 2024/         → de map van een album (door Ister aangemaakt, zie verderop)
```

Een map die de scan voor het eerst tegenkomt is **niet toegewezen**: niemand ziet de foto's
erin. In de player staat onder *Instellingen → Server → Fotomappen* elke map met het aantal
foto's; daar geeft een beheerder een map aan **één gebruiker**, aan **iedereen** (elke gebruiker
die de library mag zien), of weer aan niemand.

De mappen waar een gebruiker doorheen bladert zijn dus precies de mappen op schijf, onder de
eigen map.

Bestanden die buiten Ister om in de library zijn gezet, verschijnen na een scan. Start die met de
hand (*Libraries scannen*), of laat de server fotodirectories periodiek opnieuw scannen met
`PHOTOS_SCAN_INTERVAL` (standaard uit).

## Uploads en de telefoon-backup

Elke gebruiker kan foto's toevoegen: de telefoon-backup van de player stuurt de camerarol vanzelf
op, en de desktop- en webplayer hebben een knop *Foto's toevoegen*. Uploads gaan naar **de eigen
map van de gebruiker**, ingedeeld op de maand waarin de foto is gemaakt:

```
<map>/<jjjj>/<mm>/<oorspronkelijke bestandsnaam>
```

De map is de map die de beheerder in de uploaddirectory aan die gebruiker heeft toegewezen; wie
er nog geen heeft, krijgt een nieuwe map met de eigen naam. De oorspronkelijke bytes worden
onaangeroerd opgeslagen en het bestand houdt zijn naam (`IMG_0001.HEIC`; `IMG_0001 (2).HEIC` als
die bezet is), zodat de library ook zonder Ister bruikbaar — en te back-uppen — blijft.

Elke upload draagt de SHA-256 van het bestand:

- inhoud die de gebruiker al heeft wordt **niet twee keer opgeslagen**, hoe het bestand ook heet;
- een voltooide upload wordt **gecontroleerd** tegen de hash voordat hij telt; een overdracht die
  beschadigd aankwam wordt weggegooid en aan de client gemeld;
- *Ruimte vrijmaken* op de telefoon biedt een foto alleen aan om van de telefoon te verwijderen
  als inhoud met exact die hash op dit moment op de server staat en niet in de prullenbak ligt.

Een telefoon maakt op de achtergrond een backup met een **backup-token**: een langlevend token
dat aan één apparaat hangt en de upload-endpoints opent en verder niets (er is geen foto mee te
lezen). Het verloopt na `PHOTOS_BACKUP_TOKEN_TTL` zonder gebruik en wordt ingetrokken wanneer het
apparaat onder *Apparaten* wordt verwijderd.

Een foto die op de server is verwijderd, wordt door het apparaat dat hem stuurde niet opnieuw
geüpload.

In welke directory uploads terechtkomen: `PHOTOS_UPLOAD_DIRECTORY` (een directorynaam), of
standaard de eerste directory van de fotolibrary. De gebruikelijke reserve `UPLOAD_MIN_FREE_SPACE`
geldt.

## Albums

Een album is een eigen verzameling van een gebruiker. Een foto aan een album toevoegen is een
**verwijzing**: het bestand blijft waar het staat. De eigenaar van het album kan het delen met
andere gebruikers, elk met een rol:

| Rol | Mag |
| --- | --- |
| Kijker | kijken |
| Bijdrager | ook foto's toevoegen, en de zelf toegevoegde weer weghalen |
| Medebeheerder | ook leden beheren en foto's van iedereen weghalen |

Leden zien elke foto in het album, ook de verwijzingen naar foto's in andermans map — en alleen
zolang ze lid zijn.

Foto's die **naar een album worden geüpload** (in plaats van toegevoegd uit de eigen library)
worden opgeslagen in de eigen map van het album, `albums/<albumnaam>/`, en zijn van het album.
De map krijgt een voor het bestandssysteem veilige versie van de albumnaam en houdt die als het
album een andere naam krijgt. Een album verwijderen zet de foto's in die map in de prullenbak;
foto's waarnaar alleen werd verwezen blijven onaangeroerd.

## De prullenbak

Een foto verwijderen in de player zet hem in de prullenbak: het bestand blijft op schijf en de
foto is gedurende `PHOTOS_TRASH_RETENTION` (30 dagen) terug te zetten. Daarna — of wanneer de
gebruiker de prullenbak leegt — verwijdert de node die de directory beheert het bestand, de
preview, en bij een live photo ook het bijbehorende filmpje. Dit is de **enige** plek waar Ister
ooit een fotobestand verwijdert.

Een bestand dat buiten Ister om van de schijf wordt gehaald, verdwijnt bij de volgende scan
gewoon uit de library.

## Video's en live photos

Video's in een fotolibrary staan in de tijdlijn en worden via dezelfde HLS-pijplijn gestreamd als
films; het zijn geen films en ze verschijnen nooit in een filmlibrary.

Een live photo wordt als één item getoond, met een bewegend fragment:

- **Apple**: de foto (`IMG_0001.HEIC`) en het filmpje (`IMG_0001.MOV`) worden gekoppeld op hun
  content identifier, of op een gedeelde naam als het filmpje kort is (hoogstens 10 seconden);
- **Google motion photo**: het in de JPEG ingebedde filmpje wordt los geserveerd.

## Kaart en plaatsnamen (optioneel)

Foto's met gps-coördinaten houden die altijd. Twee optionele instellingen maken daar iets van om
doorheen te bladeren; beide kunnen naar een [HomeMaps](https://github.com/tijder/homemaps)-server
wijzen, en geen van beide is voor iets anders nodig.

| Instelling | Wat het doet |
| --- | --- |
| `PHOTOS_GEOCODER_URL` | basis-URL van een Photon-compatibele geocoder, bijvoorbeeld `https://maps.example.org/geocode`. De server vraagt daar één keer per plek (foto's binnen ~50 m delen het antwoord) de naam van de plaats op, en de player krijgt een lijst *Plaatsen*. |
| `PHOTOS_MAP_TILE_URL` | URL-sjabloon voor rastertegels, bijvoorbeeld `https://maps.example.org/tiles/styles/basic/{z}/{x}/{y}.png`. Wordt doorgegeven aan de players, die dan een kaart tonen; de server haalt zelf nooit tegels op. Zet in `PHOTOS_MAP_ATTRIBUTION` de bronvermelding die de tegels vereisen. |

Zonder geocoder verlaat geen enkele coördinaat de server. Wordt er later een ingesteld, of was hij
een tijd onbereikbaar, dan vraagt een dagelijkse run de foto's op die nog geen antwoord hebben.

## Instellingen

| Instelling | Standaard | Opmerkingen |
| --- | --- | --- |
| `PHOTOS_EXIFTOOL` | `exiftool` | het exiftool-programma |
| `PHOTOS_VIPSTHUMBNAIL` | `vipsthumbnail` | de thumbnailer van libvips |
| `PHOTOS_PREVIEW_SIZE` | `2048` | lange zijde van de opgeslagen preview |
| `PHOTOS_TRASH_RETENTION` | `30d` | hoe lang een weggegooide foto terug te zetten is |
| `PHOTOS_PURGE_INTERVAL` | `PT10M` | hoe vaak een node verwijdert wat aan de beurt is |
| `PHOTOS_UPLOAD_DIRECTORY` | eerste fotodirectory | waar uploads terechtkomen |
| `PHOTOS_UPLOAD_MAX_BYTES` | `20GB` | grootste losse foto of video |
| `PHOTOS_UPLOAD_CHUNK_SIZE` | `8MB` | chunkgrootte die de clients te horen krijgen |
| `PHOTOS_UPLOAD_IDLE_TIMEOUT` | `24h` | een upload die zo lang niets ontving wordt afgebroken |
| `PHOTOS_BACKUP_TOKEN_TTL` | `365d` | levensduur van een ongebruikt backup-token |
| `PHOTOS_SCAN_INTERVAL` | `PT0S` (uit) | periodieke herscan van fotodirectories |
| `PHOTOS_GEOCODER_URL` / `PHOTOS_GEOCODER_LANGUAGE` | leeg | plaatsnamen, zie hierboven |
| `PHOTOS_MAP_TILE_URL` / `PHOTOS_MAP_ATTRIBUTION` | leeg | de kaart, zie hierboven |

Een reverse proxy voor de server moet op `/photo-upload/` request-bodies van minstens de
chunkgrootte doorlaten, net als bij de admin-upload ([Media uploaden](11-uploading-media.md)); de
achtergrond-backup van een telefoon stuurt een heel bestand in één request, dus voor dat pad is de
grens de grootte van de grootste video.

## Problemen oplossen

- **Een foto staat er zonder beeld.** Het bestand kon niet worden gedecodeerd (beschadigd, of een
  formaat waarvoor deze libvips geen loader heeft); het serverlog noemt het (`No preview for …`).
  De metadata en het downloaden van het origineel werken nog wel.
- **Events voor `PHOTO_FILE_FOUND` belanden in de dead-letter-queue met "Cannot run program".**
  `exiftool` of `vipsthumbnail` is op die node niet geïnstalleerd.
- **Uploads mislukken met "has no permission to write".** De map is van een andere gebruiker dan
  waaronder de server draait; herstel het eigendom op de server.
- **Een gebruiker ziet na de eerste scan geen foto's.** Diens map is nog niet toegewezen.
