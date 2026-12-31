---
description: "Hoe HLS-transcoding met FFmpeg in Ister werkt: lazy segmenten, continue passes die bij elk segment kunnen beginnen, pre-transcoding op de achtergrond en multi-node-uploads."
---

# Transcoding

Streaming is HLS, geproduceerd door FFmpeg (via Jaffree) in de transcoder-module. `HlsService` +
`HlsTranscodeService` coördineren het bouwen van playlists en de FFmpeg-processen. Zie het
[transcode-flow-diagram](../diagrams/transcode-flow.md); drie triggers voeden dezelfde queue:
interactieve playback, de periodieke pre-transcode-taak en de playqueue-prefetch.

## Playlists vooraf, segmenten lazy

Een cache-miss op `GET .../master.m3u8` stuurt `TRANSCODE_REQUESTED`; `HandleTranscodeRequested` →
`generateAllPlaylists` schrijft de master- en per-stream-`.m3u8`-bestanden naar
`tmpDir/{mediaFileId}/`, terwijl de HTTP-thread pollt tot ze bestaan. Segmenten worden pas
geproduceerd als erom gevraagd wordt: een `.ts`-verzoek voor een segment dat niet bestaat stuurt
`TRANSCODE_PASS_REQUESTED` — voor een pass die bij dat segment begint, tenzij een lopende pass er
bijna is (zie de verzoekkant, verderop).

Een wachtende kijker stuurt zijn `TRANSCODE_REQUESTED` na de helft van de timeout opnieuw. Zolang
aan het eerste nog gewerkt wordt (de eerste keyframescan van een groot bestand zonder bruikbare index duurt minuten), wordt
zo'n duplicaat direct weggegooid in plaats van op een tweede listener-thread te wachten: de consumers
van de transcode-queues worden door alle bestanden gedeeld, dus wachtende duplicaten zouden elke
andere afspeelstart ophouden. Een stream-playlist wordt neergezet onder een lock per bestand die
opnieuw kijkt of hij actueel is, zodat twee threads die dezelfde playlist bouwden elkaars resultaat
nooit voor een oudere generatie aanzien.

## Continue passes, vanaf elk segment

Een kwaliteitsniveau wordt geproduceerd door **continue FFmpeg-passes** (`-f segment
-segment_times`), nooit door één proces per segment: een encoder die voor elk segment opnieuw start
reset zijn tijdstempels, en bij AAC is dat ~21 ms drift op elke grens. Wat een pass niet hoeft, is
aan het begin van het bestand beginnen. Wie op minuut zestig hervat, krijgt een pass die **bij dat
segment begint**; de segmenten die hij schrijft zijn dezelfde bestanden die een pass vanaf nul zou
hebben geschreven, dus twee kijkers op verschillende posities delen ze nog steeds.

Die gelijkheid is het hele ontwerp, en `SeekRecipe` is waar ze gemaakt wordt. Elke pass volgt één
regel: *segment `i` begint bij het eerste pakket op of na `grid[i]` min 50 ms, in de tijdlijn van de
bron zelf, en geen pass verschuift zijn tijdstempels.* Drie eigenschappen van FFmpeg bepalen de
argumenten:

- `-segment_times` wordt gemeten vanaf het eerste pakket dat de muxer krijgt, niet vanaf nul; elke
  lijst is dus `grid[i] − eersteGeschreven`.
- Met `-ss` vóór de input zet FFmpeg de tijdstempels op nul bij het seekpunt; `-initial_offset` zet
  ze terug, en bij een stream-copy gooit `-copypriorss 0` weg wat de demuxer vóór het seekpunt
  teruggeeft. Beide muxers krijgen `avoid_negative_ts=disabled`: uit zichzelf verschuift FFmpeg elke
  stream een ander stukje (de reorder-vertraging van de video, de priming van de audio), waardoor
  gekopieerde video met B-frames voorheen ~80 ms achter zijn audio lag.
- De AAC-encoder legt zijn frames op een raster van 1024 samples, geteld vanaf waar het decoderen
  begon. Een pass vanaf halverwege begint daarom *op dat raster* te decoderen, twee frames te vroeg,
  en laat het priming-pakket en die opwarmframes in een wegwerpsegment `k−1` vallen dat nooit wordt
  afgeleverd.

`HlsSeekPassFfmpegTest` draait de echte FFmpeg en vergelijkt, pakket voor pakket, een pass vanaf
halverwege met een pass vanaf nul — opnieuw gecodeerde en gekopieerde video, opnieuw gecodeerde en
gekopieerde audio, audio die later begint dan de video, AAC in MP4. `HlsRangePlaybackFfmpegTest`
doorloopt de hele keten zoals een speler dat doet. Drie waarborgen houden de recepten weg van waar
ze niet zijn vastgesteld:

- **FFmpeg 9 of nieuwer.** Op 6.1 ligt een opnieuw gecodeerde videopass vanaf halverwege 37 ms naast
  de pass vanaf nul. De server **start daarom niet** op een oudere (of onherkenbare) FFmpeg:
  `FfmpegVersionGuard` (core) laat de applicatiecontext falen met een melding die de gevonden versie
  noemt. `FFMPEG_VERSION_CHECK=false` start hem toch, en dan begint elke pass bij nul, zoals
  voorheen; dat is bedoeld voor CI op de FFmpeg van een distributie. Beide images bevatten de FFmpeg van Fedora; de CI-job
  `transcoder-ffmpeg` draait de transcoder-tests daarop en faalt als de seek-tests worden
  overgeslagen.
- **Alleen bestanden waar je halverwege in kunt** (`HlsTranscodeService.isSeekable`): Matroska/WebM
  of de MP4-familie, container en video die op nul beginnen, elke audiotrack die binnen het eerste
  segment begint. Een MPEG-TS-bron bijvoorbeeld houdt zijn pass vanaf nul. De stream-playlists
  dragen het oordeel als `#EXT-X-ISTER-SEEK:1`, zodat de node die een kijker bedient het weet zonder
  zelf te proben.
- **Elke pass controleert zichzelf.** Het eerste segment dat een pass aflevert moet beginnen waar
  zijn recept zei (±2 ms). Zo niet, dan faalt de pass, krijgt het bestand de markering
  `legacy_timing`, worden zijn segmenten verwijderd en wordt het voortaan vanaf nul geproduceerd.

`app.ister.transcoder.hls.seek-start` schakelt het gedrag: `all` (standaard), `video` (audio begint
altijd bij nul) of `off`.

### Werkmap en aflevering

Een pass schrijft in zijn eigen `tmp/{id}/.pass-{uuid}/` (`PassWorkDir`). FFmpeg sluit segment `i`
voordat het `i+1` opent; zodra `i+1` verschijnt, wordt `i` dus — atomisch — naast de playlists
gezet. Een bestand in de cache-directory is daardoor altijd compleet: niets leidt meer uit een
bestandsgrootte die niet meer verandert af of FFmpeg ermee klaar is. Een gestopte of gecrashte pass
laat geen half segment achter, een bestaand segment wordt nooit overschreven, en een pass stopt
zodra het volgende segment er al is, van een andere lopende pass is, of voorbij het gevraagde bereik
ligt. Achtergebleven werkmappen worden bij het opstarten verwijderd.

Dat geldt ook voor de `copy`-kwaliteiten (direct spelen): video wordt stream-gekopieerd en geknipt
op hetzelfde raster dat de playlists adverteren (zie de volgende paragraaf voor waar dat raster
ophoudt), en copy-audio laat elke MPEG-TS-native
codec (AAC, MP3, AC-3, E-AC-3, DTS inclusief DTS-HD, TrueHD) ongemoeid en valt alleen terug op AAC
voor codecs die MPEG-TS niet kan dragen. Een speler die Dolby- of DTS-geluid aan een receiver
doorgeeft heeft het zo nodig, ook als de video opnieuw gecodeerd moet worden: met `copyAudio=true`
op `master.m3u8` verwijzen de 720p- en 480p-varianten naar de copy-audiogroep in plaats van naar de
AAC-groep. Andersom vraagt een speler die de video ongewijzigd toont maar het geluid van het
bestand niet kan decoderen (DTS op een Apple-apparaat) om `convertAudio=true`: de copy-variant
verwijst dan naar de AAC-groep, zodat het beeld zijn resolutie houdt en alleen het geluid wordt
omgezet. TrueHD is alleen op zijn sync-pakketten te betreden, een paar milliseconden uit elkaar,
dus een copy-pass die halverwege begint start op zo'n pakket. Copy-audio werd voorheen geadverteerd als één segment dat het hele bestand
besloeg en on-demand werd gegenereerd; bij lange bestanden blokkeerde dat het eerste verzoek
minutenlang en verhongerde de audiostream van de client terwijl videosegmenten vooruit renden.
Videopasses zetten bovendien `omit_video_pes_length=0`: zonder expliciete PES-lengtes is het
laatste PES-pakket van elk segment onbegrensd, en een client die segmenten achter elkaar leest
markeert dat op elke grens als corrupt — een decodeerhapering om de paar seconden.

### Wat de master-playlist over een variant zegt

Een speler beslist aan de hand van de master-playlist of hij een variant kan afspelen, nog voor
hij een segment opvraagt. De copy-variant noemt daarom wat de analyse over het bestand heeft
opgeslagen (`HlsCodecs`, [hoofdstuk 2](02-scanning-and-analysis.md#videoformaat)): `CODECS` met
de video zoals hij is (`avc1.640029`, `hvc1.2.4.L153.B0`, `mp4v.61` voor de MPEG-2 van een
dvd-rip) en het geluid waarmee een speler begint, `FRAME-RATE`, `VIDEO-RANGE` (`SDR`, `PQ`,
`HLG`), en `SUPPLEMENTAL-CODECS` voor de Dolby Vision die over een beeld ligt dat elke speler kan
tonen (profiel 8). De 720p- en 480p-varianten noemen H.264 en AAC, want daarin worden ze
gecodeerd. Een speler die het bestand niet kan decoderen slaat de copy-variant over en neemt die,
waar hij hem voorheen probeerde en faalde: tot master-generatie 4 heette elke variant
`avc1.640028,mp4a.40.2`.

Drie beperkingen zijn bewust. Er wordt één audiostream genoemd, de eerste of die met `defaultAudio` gevraagd is: een bestand heeft vaak
een lossless track naast een track die elk apparaat afspeelt, en een speler laat een variant in
zijn geheel vallen bij de eerste codec die hij niet kent. Een codec zonder afgesproken naam laat
`CODECS` weg, zodat de speler het uit de stream opmaakt. En een bestand dat is geanalyseerd
voordat het formaat werd opgeslagen noemt zijn codec met het gebruikelijke profiel, zonder bereik
en beeldfrequentie, tot de scan die heeft gelezen.

### Geluid voor een televisie en haar receiver

De browser van een televisie speelt Dolby-geluid en geeft het door aan de receiver, maar speelt
geen DTS en geen TrueHD, en de speler in de pagina (hls.js) leest uit MPEG-TS alleen AAC, MP3 en
AC-3. Drie parameters van `master.m3u8` zijn voor zo'n speler:

- **`convertAudio=true&convertAudioTo=ac3`**: de copy-variant verwijst naar de groep `audio-ac3`,
  waarin alleen wordt omgezet wat moet. AAC-, MP3- en AC-3-tracks blijven zoals ze zijn
  (`stream_audio_<n>_copy`), elke andere wordt Dolby Digital op 640 kbit/s (`stream_audio_<n>_ac3`)
  met de kanalen die ze heeft: stereo blijft stereo, 7.1 wordt 5.1. Een server van voor deze
  wijziging negeert `convertAudioTo` en antwoordt met `audio-192k`; daaraan ziet een speler het
  verschil. Naast een copy-variant houden de opnieuw gecodeerde varianten AAC.
- **`fmp4Audio=true`**: Dolby Digital Plus (met de Atmos erin) dat ongewijzigd wordt doorgegeven komt
  in gefragmenteerde MP4, de enige vorm waarin hls.js het leest: `stream_audio_<n>_fmp4.m3u8`, met
  `seg_audio_<n>_fmp4_init.mp4` als `EXT-X-MAP`. Ander geluid blijft MPEG-TS. Net als bij de video
  hieronder krijgt alleen een bestand dat halverwege te betreden is deze vorm. Samen met
  `convertAudioTo=ac3` wordt de track niet omgezet.
- **`defaultAudio=<stream-id>`**: de track die `DEFAULT=YES` is, en het geluid dat `CODECS` noemt.
  Een id waar het bestand geen audiostream voor heeft wordt genegeerd; dan is de eerste track de
  standaard.

Een AC-3-pass mag net als een AAC-pass halverwege beginnen, op het eigen raster van de encoder van
1536 samples (`SeekRecipe.ac3Encode`).

### Een speler die de video niet kan tonen zoals hij is

Zo'n speler vraagt om `direct=false&transcode=true`, en kan dan nog steeds zoveel van het bestand
vragen als hij wel afspeelt:

- **`maxHeight=1080`** voegt een 1080p-variant (5 Mbit/s) toe boven die van 720p, voor een bestand
  dat groter is dan 720p. Die is er nooit ongevraagd, wordt nooit vooraf gemaakt, en geldt niet voor
  een ingebrande ondertitel: op de CPU kost hij ongeveer het dubbele van 720p. Een server van voor
  deze wijziging negeert het en stopt bij 720p.
- **`convertAudio=true&convertAudioTo=ac3`** zonder `direct` geeft de opnieuw gecodeerde varianten
  de groep `audio-ac3` van hierboven, zodat een film in een videoformaat dat de speler mist zijn
  surroundgeluid houdt.

Beeld in HDR (`smpte2084` of `arib-std-b67`) wordt bij het opnieuw coderen teruggerekend naar
BT.709 (`ToneMap`): de varianten zijn 8-bits H.264, die een speler als gewoon beeld toont, en
onbewerkt worden de kleuren van HDR flets. FFmpeg doet dat op de CPU, na het verkleinen, met de
filters `zscale` en `tonemap`; met `nvdec` blijven het decoderen en verkleinen op de GPU. Zonder die
filters is het beeld zoals het was, en dat staat dan in de log. Het beeld van Dolby Vision-profiel 5
wordt niet teruggerekend: dat heeft eigen kleuren, die alleen een decoder voor Dolby Vision leest.

### De gekopieerde video in gefragmenteerde MP4

MPEG-TS heeft geen afgesproken plek voor wat Dolby Vision bij elk beeld vertelt en al helemaal
niet voor AV1 en VP9, en de spelers van Apple nemen HEVC alleen in gefragmenteerde MP4. Met `fmp4=true` op `master.m3u8` verwijst de
copy-variant naar `stream_video_fmp4.m3u8`: dezelfde video, op hetzelfde raster, als
`seg_video_fmp4_NNNNN.m4s` achter één initialisatiesegment (`seg_video_fmp4_init.mp4`, de
`EXT-X-MAP` van de playlist). Het geluid en de opnieuw gecodeerde varianten blijven MPEG-TS. Het
wordt gegeven voor H.264, HEVC, AV1 en VP9 in een bestand waar je halverwege in kunt; elk ander
bestand antwoordt met de MPEG-TS-copy, net als een server die de parameter niet kent. Die copy
leest geen speler bij AV1 en VP9, dus wie erom vraagt moet `stream_video_fmp4.m3u8` in het antwoord
zien, en anders omgezette video vragen. AV1 met Dolby Vision zonder gewoon beeld eronder wordt nooit
zo gegeven.

- **Eén tijdlijn.** De MPEG-TS-muxer vertraagt elke timestamp met 1,4 seconde; de MP4-pass telt
  hetzelfde erbij (`-initial_offset`), schrijft geen edit list en laat elk fragment zeggen waar
  het ligt (`frag_discont`), zodat een beeld op precies het moment staat dat het in MPEG-TS
  heeft en naast de MPEG-TS-audiorenditions speelt. `HlsFmp4PassFfmpegTest` houdt de twee tegen
  elkaar.
- **Segmenten zonder header.** De segment-muxer van FFmpeg schrijft elk segment als een eigen
  bestand, met `ftyp` en `moov` erbij. `PassWorkDir` levert een segment af vanaf zijn eerste
  `moof`, zodat een pass vanaf halverwege byte voor byte schrijft wat een pass vanaf nul
  schrijft.
- **De header wacht niet op een pass.** Een speler vraagt het initialisatiesegment vóór zijn
  eerste segment; het wordt ter plekke gemaakt uit het eerste beeld van het bestand, en zet dus
  nooit een pass op de verkeerde plek in gang.
- **`hvc1`, tenzij het bestand dat niet kan.** `hvc1` (en `dvh1` voor Dolby Vision-profiel 5)
  beloven de parametersets in de header. Een bestand dat ze alleen bij zijn beelden bewaart —
  een remux van een stream — krijgt `hev1` (`dvhe`), voor header en pass gelijk.

Geplande pre-transcoding maakt deze rendition niet; hij wordt geschreven als een speler erom
vraagt.

## Het grid stopt waar de stream stopt

Het knipraster komt uit de video-keyframes, maar elke stream eindigt ergens anders. De segment-muxer
knipt op het eerste keyframe op of na elk gevraagd tijdstip, dus een knip waar niets meer te knippen
valt levert geen bestand op — en een playlist die het tóch adverteerde beloofde iets waarop geen
enkel verzoek ooit antwoord kon krijgen. Dat gebeurt in twee vormen: audio eindigt vaak eerder dan de
container (heel gewoon in mkv), en de laatste knip van een videokopie kan precies op het allerlaatste
keyframe landen, waar het van tijdstempelafronding en de kniptolerantie afhangt of hij nog splitst.

Zo'n grens wegtrimmen kost niets. Het raster voedt de FFmpeg-pass én de playlist, dus het segment
raakt niet verweesd — het vorige loopt in plaats daarvan door tot het einde van de stream, en een
pakkettelling over een getrimd raster laat elk pakket van de bron nog aanwezig zien.

`SegmentGrid` wordt daarom per stream en per rol gebouwd: `HlsTranscodeService.gridFor` meet waar
die stream eindigt — de videopakketscan rapporteert zowel het laatste keyframe (voor een kopie) als
het einde van het laatste pakket (voor een re-encode), en de audiostreams krijgen samen één extra ffprobe
die via `-read_intervals` alleen de laatste 30 seconden leest. Die probe leest, net als de probe die
het pakket opzoekt waarop een audiokopie halverwege begint, **alle** streams en filtert op
`stream_index`: met `-select_streams` gooit ffprobe de videostream weg, en in een Matroska-bestand
kan alleen via de video-index gesprongen worden — de "sprong" leest het bestand dan vanaf de eerste
byte (negen minuten per audiostream bij een film van 74 GB). Beide probes worden na
`seek-probe-timeout-ms` (standaard 30 s) gestopt. Grenzen die minder dan een kwart seconde
overlaten vervallen, en de laatste `#EXTINF` volgt het gemeten einde in plaats van de containerduur.
Een probe die niets kan meten valt terug op de containerduur en knipt niets weg, zodat een mislukte
probe een playlist nooit kan inkorten. Remote invoer wordt op deze manier nooit geprobed: die wordt
gelezen via `/mediaFile/{id}/download`, dat geen byte-ranges serveert, dus een zoekende probe zou
ontaarden in het hele bestand over het netwerk streamen.

De playlist en de pass gaan allebei via `gridFor` met dezelfde argumenten, zodat wat geadverteerd
wordt en wat geproduceerd wordt niet uit elkaar kunnen lopen. Als vangnet voor wat de meting niet
kan bereiken worden de segmenten die een afgeronde pass schreef geteld vóórdat de done-marker wordt
geschreven, en wordt de playlist daarop teruggeknipt; dat repareert meteen cachemappen van vóór deze
wijziging. Een segment dat een afgeronde pass nooit schreef antwoordt 404, geen 503 — het komt niet
meer, en "probeer opnieuw" liet clients urenlang opnieuw proberen.

Het zichtbare gevolg: bij zo'n bestand kan de playlist een fractie van een seconde, en bij audio een
seconde of zo, eerder eindigen dan de containerduur zegt. Er gaat geen beeld of geluid verloren — het
laatste segment draagt het — alleen de geadverteerde duur is nu de eerlijke.

Een scan van elk videopakket duurt zo lang als het lezen van het bestand: minuten voor een film op
een netwerkmount, negen voor een van 74 GB. Voor een **Matroska-bestand op lokale opslag** komt het
grid daarom eerst uit de eigen index van het bestand (`FfprobeService.cueVideoTiming`):
`mkvextract` leest de **Cues** van het videospoor in een fractie van een seconde, en één FFprobe
met een handvol leesintervallen vult aan wat de Cues niet zeggen — het eerste keyframe, het laatste
keyframe en het einde van het laatste pakket — en zoekt de laatste cue en drie ertussenin op om te
controleren dat het keyframes zijn van de eerste videostream zoals FFmpeg die timet. De Cues hoeven
niet elk keyframe te noemen, dus zo'n grid kan op andere plaatsen knippen dan een pakketscan zou
doen; een segment begint hoe dan ook op een keyframe. Alles wat niet klopt betekent de pakketscan
zoals voorheen: geen `mkvextract` (`app.ister.server.mkvextract`), een andere container, een
remote- of S3-invoer, geen Cues, Cues die meer dan 15 s uit elkaar liggen of meer dan 60 s voor het
einde van het bestand ophouden, een cue die geen keyframe is. Omdat de twee kunnen verschillen,
houdt een bestand waarvan de streamplaylists al zonder opgeslagen grid in de tmp-map staan de
pakketscan.

Het antwoord wordt in beide gevallen bewaard: `media_file_keyframe_grid` (V56) bevat hem per mediabestand,
gekoppeld aan de bestandsgrootte, en `KeyframeGridStore` leest hem terug voordat FFprobe wordt
gevraagd. Het is een cache: een onbereikbare database of een rij van een vervangen bestand betekent
"scannen". Playlists van een oudere generatie (`#EXT-X-ISTER-GRID`) worden opnieuw gegenereerd, en
de segmenten die ervoor geschreven zijn worden eerst verwijderd — generatie 3 verschuift geen
tijdstempels meer, en een rendition mag de twee tijdlijnen niet mengen.

## Concurrency

`transcodeExecutor` is een vaste pool ter grootte van
`app.ister.transcoder.hls.max-concurrent-passes` (default 4), extra begrensd door de
`concurrentFileSlots`-semafoor (`max-concurrent-files`, default 2). Een pass houdt een thread vast
voor de volledige duur van het bestand. Pre-transcoding concurreert om dezelfde pool, dus het is
makkelijk om interactieve playback uit te hongeren — vandaar dat achtergrondwerk gethrottled en
preëmptabel is (zie hieronder).

Een interactieve pass die zijn stream **kopieert** (`video_copy`, `video_fmp4`, `audio_<n>_copy`)
neemt geen thread van die pool: hij draait op `copyExecutor`, die alleen door de bestandsslots
begrensd is. Een kopie kost vrijwel geen CPU, en de gekopieerde video waar een kijker op wacht mag
niet achter de encodes staan van renditions die een player alleen maar opende. Kopieën in de
achtergrond blijven in de begrensde pool, waar hun budget ze tegenhoudt.

### De verzoekkant: wachten zonder iets vast te houden

Een playlist- of segmentverzoek dat binnenkomt voordat de transcoder het bestand heeft
geproduceerd, parkeert in een pollloop tot maximaal
`master-playlist-timeout-ms` / `segment-timeout-ms`.

Voor een segment beslist `HlsService.segmentOrWait` ook *waarop* het wacht. `RangePlanner` (één per
rendition) ziet alleen welke segmenten bestaan en welke passes deze node kent, en meet hoe snel die
opschieten door hun segmenten te zien binnenkomen — hetzelfde bewijs, of de pass nu in dit proces
draait, op een helper of op een andere node. Is de dichtstbijzijnde pass onder het gevraagde segment
er binnen `seek-wait-seconds` (standaard 8), dan wacht het verzoek; anders vraagt het een pass aan
over `[gevraagd segment, eerstvolgend bestaand segment)`. De beslissing wordt elke twee seconden
opnieuw genomen, zodat een pass die stierf of net te vroeg stopte wordt vervangen. Een pass waarvan
de kijker verder is gegaan — 15 s geen verzoek voor zijn stuk terwijl er wel om een andere pass van
de rendition wordt gevraagd — stopt zichzelf.

Twee dingen houden het wachten goedkoop:

- **Geen databaseverbinding tijdens het wachten.** `HlsService` leest zijn entiteiten in korte
  read-only-transacties en geeft platte waarden aan de loops, en de HLS-paden (plus de
  node-naar-node-streams van `/mediaFile/{id}/download`) zijn in `OpenInViewConfig` uitgesloten van
  open-in-view. Met de standaard open-in-view-bedrading leefde de Hibernate-sessie van het verzoek,
  en daarmee een gepoolde JDBC-verbinding, tot het antwoord geschreven was, dus elke wachtende
  speler kostte één verbinding uit de pool. `HlsWaitConnectionIntegrationTest` bemonstert de
  Hikari-pool tijdens zo'n wachttijd en faalt als er een verbinding wordt vastgehouden.
- **Ook geen platform-thread.** `spring.threads.virtual.enabled` staat aan (`core.yaml`, vastgelegd bij
  het bouwen van de native image omdat hij bean-condities stuurt): Tomcat,
  de RabbitMQ-listeners en de schedulers draaien op virtual threads, dus een geparkeerd verzoek is
  een geparkeerde continuation in plaats van een van de 200 Tomcat-threads. Java 25 pint een
  virtual thread niet meer binnen `synchronized`, dus de monitors die de transcoder rond
  ffmpeg-runs vasthoudt hebben geen speciale behandeling nodig. Eén ding mogen virtual threads
  niet veranderen: met ze aan zou Spring Boot elke GraphQL-resolver op de application task
  executor draaien, buiten de request-thread en dus zonder zijn open-in-view-sessie.
  `GraphQlControllerConfig` (api) definieert de controller-configurer zonder die executor, zodat
  resolvers op de request-thread blijven draaien.
  Een tweede regel volgt uit de native image: GraalVM's virtual-thread-poller kan een blokkerende
  socket-read zijn hele timeout geparkeerd laten terwijl de data al binnen is (oracle/graal #13787),
  dus elke uitgaande HTTP-call, inclusief de JWKS-fetch van Spring Security, loopt via de JDK
  HTTP-client (`JdkHttpClients` in core), die zijn I/O op een eigen platform-thread doet.

### Een pass stopt voor zijn kijker

Een interactieve pass loopt niet hoe dan ook door tot het einde van het bestand. `ViewerDemand`
geeft elke zulke pass drie redenen om te stoppen, elk met een eigen instelling onder
`app.ister.transcoder.hls`:

| Instelling | Standaard | De pass stopt wanneer |
|---|---|---|
| `max-lead-seconds` | 600 | hij zo ver (in mediatijd) voorloopt op de verste kijker |
| `idle-stop-seconds` | 30 | er zo lang geen teken van een kijker is geweest |
| `pause-stop-seconds` | 600 | zijn kijker zo lang op pauze staat (waarna `idle-stop-seconds` gaat lopen) |

Er is een vierde, zonder instelling: een rendition waarvan **niet meer dan twee segmenten naast
elkaar zijn opgevraagd** is alleen geopend, niet afgespeeld, en zijn pass stopt 30 s media
daarvoorbij (`ViewerDemand.PROBE_LEAD_SECONDS`), wie het bestand ook kijkt. De HLS-demuxer van
FFmpeg, en dus mpv, leest het eerste segment van *elke* rendition die een master-playlist noemt, en
vraagt het tweede alvast op, voordat hij er een afspeelt; die passes liepen elk `max-lead-seconds` door en lieten de rendition die wél wordt
afgespeeld op een thread wachten. Een player die toch met de rendition verdergaat heeft een halve
minuut om af te spelen terwijl het vooruitkijken (hieronder) het volgende stuk start. Het staat uit
wanneer `max-lead-seconds` 0 is, omdat er dan niets vooruitkijkt.

Met de waarde 0 staat die reden uit. Twee dingen tellen als teken van een kijker: een
**afspeelsessie** die het mediabestand open heeft (de `updatePlayQueue`-heartbeats, via de
status-fan-out op elke node bekend, met de positie van de kijker), en een **segmentverzoek** op de
node die de kijker bedient. Een sessie eindigt 60 s na haar laatste heartbeat, of direct wanneer de
player bij het sluiten de mutatie `endPlayback(playQueueId)` aanroept — daardoor komt de CPU binnen
een halve minuut vrij als iemand wegklikt. Een node die voor een pass geen van beide heeft gezien
(hij transcodeert voor een kijker van een andere node wiens player geen heartbeats stuurt) kan een
kijker niet van geen kijker onderscheiden en laat de pass lopen, zoals voorheen.

Stoppen kost nooit iets: de geschreven segmenten blijven staan, en een pass kan bij elk segment
beginnen. Om te voorkomen dat een kijker tegen het einde aanloopt van wat een ingehouden pass
schreef, kijkt de verzoekkant vooruit: bij elk segment dat hij serveert plant `HlsService.lookAhead`
het eerste ontbrekende segment binnen de helft van `max-lead-seconds` alsof erom gevraagd was, en
geeft een pass die al onderweg is de tijd die de kijker nodig heeft om er te komen. Alleen passes
waar halverwege ingestapt kan worden (`#EXT-X-ISTER-SEEK`) worden zo gestopt; achtergrondpasses
(pre-transcode) hebben geen kijker en stoppen alleen door preëmptie.

## Pre-transcoding en achtergrondprioriteit

`PRE_TRANSCODE_RECENTLY_WATCHED` (per disk, elke 15 minuten) leest de continue-watching-entries
([hoofdstuk 5](05-continue-watching-and-status.md)) — precies de items die gebruikers hierna gaan
spelen, plus de episode dáárna, zodat autoplay nooit stilvalt — en stuurt `TRANSCODE_REQUESTED` met
`preTranscode=true`. Bestanden zonder geanalyseerde streams gaan eerst terug door
`MEDIA_FILE_FOUND`.

Pre-transcode-passes worden versmald door `PassFilter`, op basis van de instellingen van de
gebruikers die het bestand binnentrokken: alleen audiostreams in een voorkeurstaal
(`user_settings.preferred_audio_languages`, met fallback op `app.ister.languages`) en alleen
videovarianten tot `max_video_height`. De 64k-audiobitrate wordt nooit geproduceerd —
`HlsPlaylistBuilder` vouwt die groep samen met 192k, dus geen enkele master-playlist verwijst
ernaar. Interactieve playback gebruikt `PassFilter.none()`: die moet elke track kunnen serveren
waar een speler om vraagt, en start passes toch al lazy. Een afgeronde achtergrondpass trekt de
volgende wachtende pass van hetzelfde bestand binnen; anders zou een wegens budget gedropte pass
moeten wachten op de volgende pre-transcode-cyclus.

Een pre-transcode weet ook waar de kijker gebleven was: `PreTranscodeTarget.resumeMilliseconds` (de
laatste onafgemaakte watch-status van de gebruikers die het bestand binnentrokken) reist mee in
`TranscodeRequestedData`, en de passes beginnen bij het segment waarin die positie valt. Het deel
dat de kijker gaat zien komt eerst; wat ervoor ligt wordt daarna aangevuld.

Achtergrondpasses (`background=true`) draaien alleen op restcapaciteit (`max-background-files`,
`max-background-passes`) en worden **gepreëmpt** — FFmpeg gestopt, het event vervalt; de
scheduler/prefetch stuurt later opnieuw — zodra interactieve playback een slot of thread nodig
heeft. Achtergrond-FFmpeg draait daarnaast met OS-niceness (`app.ister.server.background-nice`, default 10, 0 = uit; dezelfde `BackgroundFfmpeg`-wrapper bedient de analyse-handlers in disk)
via een bij startup gegenereerd wrapper-script, met terugval op normale prioriteit als `nice`
ontbreekt. Een rendition krijgt haar `done_<segmentPrefix>`-marker zodra elk segment uit haar playlist
bestaat, welke passes ze ook schreven; alleen die marker (niet de enkele aanwezigheid van segmenten)
laat een latere pre-transcode haar overslaan. Alleen een pass die tot het einde van het bestand liep
mag een playlist inkorten — een rendition die uit meerdere passes is opgebouwd heeft gaten die
simpelweg nog niet geschreven zijn. Diezelfde
marker houdt de administratie van afgeronde passes in het geheugen eerlijk: een her-analyse wist de
cache-dir vanuit de disk-module, die daar niet bij kan, dus een afgeronde pass waarvan de marker
verdwenen is wordt vergeten en bij de volgende segment-request opnieuw gestart, in plaats van tot
een herstart "segment not produced" te antwoorden.

## Crop-detectie en transcoderen

De bestandsanalyse detecteert ingebakken zwarte balken en slaat de crop-rechthoek op op de
video-`MediaFileStreamEntity` ([hoofdstuk 2](02-scanning-and-analysis.md)). De transcoder past
die **bewust niet** toe: geen enkele FFmpeg-pass voegt een crop-filter toe, en streams worden
getranscodeerd mét de balken. Croppen is het werk van de client — de player leest de rechthoek
uit de GraphQL-cropvelden, schaalt hem naar de gedecodeerde afmetingen van wat hij afspeelt
(direct play of elke HLS-variant, die verkleind kan zijn) en past hem toe als mpv `video-crop`.

Die verdeling vermijdt drie serverside problemen tegelijk: de COPY-variant (`-c:v copy`) kan
nooit gefilterd worden, dus een serverside crop zou ABR-wissels tussen COPY en een
getranscodeerde variant in kadrering laten verspringen; een serverside crop zonder bijpassend
client-contract zou dubbel worden toegepast; en de geadverteerde `RESOLUTION`-waarden in de
masterplaylist zouden per variant herrekend moeten worden. De bekende beperking van het
client-side ontwerp is de webplayer, die geen mpv heeft en de balken toont — de enige plek waar
een serverside crop ooit iets zou toevoegen.

## Bitmap-ondertitels

Ondertitels van blu-ray (PGS) en dvd (VobSub) zijn plaatjes, geen tekst. Ze worden nooit
ge-OCR'd, en alleen ingebrand voor een player die daar als laatste redmiddel om vraagt
([hieronder](#ingebrande-ondertitels-laatste-redmiddel)): de server geeft de plaatjes zelf aan de player, die ze in een
overlay boven de video tekent. Een ondertitel wisselen of wijzigen raakt dus nooit een
getranscodeerd segment, en de kijker ziet precies wat er op de disc stond.

`HlsBitmapSubtitleService` maakt per bitmapstream een cue-index plus een paar sprite-sheets in
de transcode-tmp-dir van het bestand:

- `bsub_{streamId}.json` — `{version, width, height, sheets[], cues[]}`; een cue is
  `{s, e, x, y, w, h, sheet, sx, sy, forced}`: begin/eind in milliseconden, positie en maat op
  het ondertitelcanvas van `width`×`height`, en de hoek van de sprite binnen sheet nummer `sheet`.
- `bsub_{streamId}_{NN}.png` — RGBA-sheets, in weergavevolgorde op planken gepakt (hoogte
  maximaal 2048 px), zodat een player alleen de sheet rond de afspeelpositie nodig heeft.
- `bsub_{streamId}.gen` — generatiemarker (`BITMAP_GENERATION`); verhoog hem als de parsers of
  het formaat wijzigen en verouderde artefacten worden bij het volgende verzoek opnieuw gemaakt.

Het genereren is **lazy en goedkoop**. FFmpeg decodeert niets: één run kopieert de pakketten
van *alle* bitmapstreams van het bestand eruit (`-c:s copy`, PGS als `.sup`, VobSub als `.mks`
→ `mkvextract` → `.idx`/`.sub`), en de pure-Java `PgsParser`/`VobSubParser` in
`transcoder/.../bitmapsub/` doen de rest — een paar seconden voor een blu-ray-aflevering van
40 minuten, vooral bepaald door het één keer lezen van de container. `PngEncoder` schrijft de
sheets met de hand (`Deflater` + CRC32): de PNG-writer van ImageIO heeft geen JNI-hints in de
native image, en niets hier heeft AWT nodig. Het genereren start op de achtergrond (een virtual
thread, geen transcode-slot) zodra de playlists van een bestand vooraf worden gemaakt, en de
`GET /hls/{mediaFileId}/bsub_…`-endpoints genereren bij een miss, onder een lock per bestand.
Met een gedeelde tmp-store worden de artefacten daar gepubliceerd en net als segmenten
doorgelezen. Omdat ze in de tmp-dir staan, verlopen ze samen met de rest van de
transcode-cache — geen databaserij, geen bestand in de cache-directory.

Cue-tijden zijn **ruw**: ze liggen op dezelfde bij nul beginnende tijdlijn als de positie van
de player, omdat de pakketkopie net als de transcode-passes naar de start van de container
herbaseert. De `SUBTITLE_OFFSET_MS`-verschuiving van de WebVTT/SRT-renditions compenseert een
detail van de MPEG-TS-muxer en geldt hier niet. Voor `dvb_subtitle` bestaat geen parser; die
wordt zo niet geserveerd.

## Ingebrande ondertitels (laatste redmiddel)

**Een client hoort dit niet te gebruiken.** Een ondertitel hoort in de player thuis: tekst als
WebVTT/SRT, plaatjes als de sprite-sheets hierboven. Inbranden bestaat alleen voor een player
die geen van beide kan — een televisie die een kale HLS-URL afspeelt, een cast-doel, een app
van derden — en het is de duurste manier waarop de server een ondertitel kan tonen:

- de video wordt **volledig ge-encodeerd, één keer per ondertitel en per kwaliteit**; er wordt
  niets gedeeld met de gewone renditions of met een andere ondertitel van dezelfde film;
- de gekopieerde video kan niet meedoen (een stream copy wordt nooit gefilterd), dus de kijker
  krijgt **hooguit 720p of 480p H.264** — nooit het originele beeld, 4K, HDR of Dolby Vision;
- een andere ondertitel kiezen, of hem uitzetten, **start een nieuwe encode** en een nieuwe
  afspeelsessie;
- **er wordt niets vooruit gemaakt**: pre-transcoding en play-queue-prefetch maken nooit een
  ingebrande rendition, dus elke start wacht op de encoder;
- elke kijker houdt zo een van de vier pass-threads en een bestandsslot bezet zolang hij kijkt,
  op de CPU, ook op een server met hardware-decoding.

De volgorde die een client hoort te proberen: (1) de `SUBTITLES`-renditions van de
masterplaylist of de zelf geladen `sub_{id}.srt`, (2) `bsub_{streamId}.json` + sprite-sheets in
een eigen overlay, (3) pas dan `burnSubtitle`.

Een client vraagt het met `GET /hls/{mediaFileId}/master.m3u8?burnSubtitle=<id van de
ondertitelstream>`. Die master bevat alleen de ge-encodeerde varianten (`direct`, `transcode`,
`convertAudio` en `fmp4` worden genegeerd, `copyAudio` blijft gelden), geen `SUBTITLES`-groep,
en de tag `#EXT-X-ISTER-BURN-IN:<streamId>`. 400 als de stream geen ondertitel van dat bestand
is, 409 als de FFmpeg van de server hem niet kan tekenen.
`getServerInfo { burnInTextSubtitles burnInBitmapSubtitles }` vertelt het een client vooraf. Er
is geen schakelaar: inbranden komt mee met de ge-encodeerde varianten, voor zover de
FFmpeg-build reikt (tekst vraagt het `subtitles`-filter, dus libass, plus een font — beide
images bevatten fontconfig en Noto Sans; plaatjes vragen alleen `overlay`).

Een ingebrande rendition is een gewone ge-encodeerde rendition onder een eigen label,
`720p-burn-<streamId>` (`BurnIn`): `stream_video_720p-burn-<id>.m3u8`,
`seg_video_720p-burn-<id>_NNNNN.ts`, pass-key `<mediaFileId>_video_720p-burn-<id>`. In het label
zit geen underscore, omdat segmentnamen daarop gesplitst worden. Grid, werkmap, range-passes,
`ViewerDemand`, uploads naar een andere node en de tmp-opruiming behandelen hem daardoor als
elke andere rendition, en hij speelt naast de gewone audio-renditions. Een node van vóór deze
wijziging kent het label niet en dead-lettert het pass-verzoek: upgrade helpers tegelijk met
de owner.

Wat de pass doet verschilt per soort (`HlsTranscodeService.addBurnInVideo`):

- **Tekst** (SRT, ASS/SSA, mov_text, een externe `.srt`) wordt door libass in de filterketen
  gerenderd, op de resolutie van de bron, en daarna mee verkleind. De ondertitelstream wordt
  eerst uit de bron gekopieerd naar `burn_{streamId}.mkv` in de tmp-dir — één keer, niets
  gedecodeerd, **met de fonts die het bestand meedraagt**, zodat ASS-opmaak, posities en
  lettertypen behouden blijven. (De bron zelf aan het filter geven zou elke pass de hele film
  laten lezen vóór zijn eerste beeld.) Een externe SRT wordt gekopieerd naar
  `burn_{streamId}.srt`: in zijn eigen pad kan van alles staan waar een filtergraph over
  struikelt. Een SRT die uit een ingebedde ASS/SSA-stream is *geëxtraheerd* staat voor die
  stream (`BurnIn.resolve`): de player kent alleen de SRT, de ingebedde stream heeft de opmaak.
  De eerste start van zo'n rendition duurt zo lang als het bestand één keer lezen.
- **Plaatjes** (PGS, VobSub, DVB) zijn een tweede invoer van een filtergraph: de
  ondertitelstream van de bron die de pass toch al leest wordt over de video gelegd
  (`overlay`), zijn canvas op de breedte van de video gebracht en gecentreerd. Er wordt niets
  geëxtraheerd.

Beide werken op frames in het systeemgeheugen: VAAPI houdt zijn `format=nv12,hwupload` aan het
eind van de keten, NVDEC decodeert voor deze passes in software
(`HardwareAccel.softwareInputArgs` / `softwareScaleFilter`).

**Passes die halverwege beginnen** laten het recept van `SeekRecipe` ongemoeid. Met `-ss` komen
de beelden bij het filter aan met de klok op nul terwijl de ondertitel vanaf het begin van de
film telt, dus voor tekst is de keten
`setpts=PTS+round(seek/TB),subtitles=…,setpts=PTS-round(seek/TB)`: een heel aantal ticks vooruit
en weer terug, elk beeld vertrekt met de timestamp waarmee het binnenkwam. Bij plaatjes gaat
één ding verloren: een ondertitel die **al in beeld stond** waar de pass begint kent hij niet,
en die ontbreekt tot de volgende verschijnt — hetzelfde als in elke player na een seek, maar
hier blijft het in dat segment staan voor wie het daarna bekijkt. `HlsBurnInFfmpegTest` bewijst
dit alles op de echte FFmpeg (ondertitel op het juiste moment in beeld, dezelfde pakkettijden
als de pass vanaf nul); wijzig deze filters nooit zonder die test.

## Retentie

Twee losse sweeps schonen de transcode-cache op, gestuurd door verschillende properties:

- **`HlsTranscodeService.cleanupOldFiles`** draait elke 15 minuten. Die verwijdert een cache-dir
  pas als elk bestand erin `app.ister.transcoder.hls.cache-retention-hours` (default 2) onaangeraakt
  is **én** de `keep_until`-deadline van de dir (de hoogste ooit ontvangen `keepUntilEpochMillis`)
  verstreken is. De playqueue-prefetch stuurt nu + `app.ister.server.prefetch.keep-hours` (default
  24 uur); de periodieke pre-transcode stuurt +30 min en ververst dat elke 15 minuten zolang de
  entry in aanmerking komt. Eén uitzondering: een dir met **uitsluitend `.m3u8`-playlists** blijft
  permanent staan — dat zijn de scan-time-playlists voor muziek, een paar KB die de eerste
  afspeelactie instant maken. De uitzondering is bewust zo smal: een dir met geëxtraheerde
  ondertitels of andere restanten maar zonder `.ts` veroudert alsnog.
- **`TmpTranscodeCleanupScheduler`** draait dagelijks (cron `app.ister.server.cache-cleanup.cron`)
  en pakt wat de eerste sweep niet kan zien: **wezen** — dirs waarvan het mediabestand niet meer in
  de database bestaat — worden onvoorwaardelijk verwijderd, en stilliggende dirs zonder actieve
  FFmpeg-pass na `app.ister.server.cache-cleanup.min-age` (default 24 uur). Deze sweep negeert
  `keep_until` en gehoorzaamt de gedeelde vlag `app.ister.server.cache-cleanup.dry-run` (default
  `true` — hij logt alleen totdat die omgezet wordt).

## Zien wat de passes doen

Drie dingen maken de transcoder zichtbaar zonder logs te lezen:

- **Voortgang en capaciteit op de status-exchange.** `TranscodeActivityPublisher` publiceert,
  naast welke passes draaien, per pass het startsegment, het hoogste afgeleverde segment en het
  aantal segmenten, de capaciteit van de node (`HlsTranscodeService.capacity()`: bestandsslots en
  pass-threads in gebruik, en de passes die op een van beide wachten) en de onlangs beëindigde
  passes. Een verandering in welke passes draaien, wat er eindigde of de capaciteit gaat meteen
  de deur uit; alleen voortgang elke 10 s; een idle node herhaalt zichzelf elke 5 minuten, zodat
  een node die later startte toch weet dat hij er is.
- **Waarom een pass eindigde.** `runPass` is de ene plek waar elke pass eindigt, en legt daar een
  `EndedPassView` vast: `FINISHED` (het einde van het bestand, van zijn bereik, of een segment
  dat er al was), `STOPPED` (de reden van `ViewerDemand` of de abandon-regel), `PREEMPTED`, of
  `FAILED` met de melding van FFmpeg. De pass-lus (`PassWatch`) meldt zich via een `ThreadLocal`
  in de administratie van de pass op zijn eigen thread. Een node bewaart de laatste 20; een
  achtergrondpass die werd gedropt voordat hij draaide (geen budget) zit er niet bij.
  `TranscodeActivityRegistry` bewaart de capaciteit en de beëindigde passes per node los van de
  lopende, omdat een idle node uit die laatste verdwijnt.
- **De bestanden van één media file.** De admin-query `transcodeState(mediaFileId)`
  (`TranscodeStateService`) leest de tmp-directory van de antwoordende node en de gedeelde
  tmp-store: per rendition de seek-tag, de done-marker, segmenten beloofd tegenover aanwezig, de
  gaten, en de startsegmenten van de passes die daar wachten of draaien; plus de
  `legacy_timing`-marker met zijn reden en het aantal kijkers. Hij schrijft niets en start
  niets. De passes in het antwoord (`running`, `ended`) komen uit de registry en dekken dus elke
  node.

De nieuwe velden liften mee op de bestaande `TranscodeActivityStatusData`, niet op een nieuw
berichttype: een statustype dat een oudere node niet kent heeft daar geen handler en zou tijdens
een rolling upgrade op zijn status-queue dead-letteren, terwijl een onbekend veld gewoon wordt
genegeerd.

## Multi-node

Transcode-queues zijn directory-gescoped (`TranscoderQueueNamingConfig` boven op
`DirectoryQueueNames`, [hoofdstuk 1](01-event-system.md)), dus een transcode draait op de node die
het bronbestand bezit — of op een helper-node die de directory onder `app.ister.helper.disks` met de
`TRANSCODE`-job opsomt en dezelfde queues meeleest. Als de node die transcodeert niet de node is die
het afspelen bedient, uploadt een watcher-thread elk afgeleverd segment naar de eigenaar via `POST
/transcode/upload/{id}/{fileName}` (`FileController`, dat naar een tijdelijk bestand schrijft en het
dan op zijn plek zet: ook daar bestaat een segment pas als het compleet is). Meerdere passes kunnen
aan één rendition werken; hun watchers delen één administratie van wat verstuurd is. Is de bron zelf remote, dan voert
`MediaFileInputResolver` FFmpeg de getokeniseerde `/mediaFile/{id}/download`-URL van de eigenaar in
plaats van een lokaal pad; dat endpoint serveert byte-ranges, zodat FFmpeg's seeks en de
stream-eind-probes van de transcoder goedkoop blijven. Ook het pad van een
`EXTERNAL_SUBTITLE`-stream is eigenaar-lokaal (cache-directory of een sidecar-`.srt`), dus een
remote transcoder haalt hem eenmalig op via `/mediaFileStream/{id}/download` naar de
transcode-cachemap van het bestand.

Een S3-directory heeft geen eigenaar: elke gekoppelde node mag de transcode-queues lezen, en de
node waar de client mee praat is niet noodzakelijk de node die de pass draait.
`TranscodeRequestedData` en `TranscodePassRequestedData` dragen daarom `requestingNodeUrl`; een
transcoderende node pusht naar die node als het een andere is (`SegmentUploadCoordinator.uploadTarget`,
de klasse die de push-doelen en de segment-watcher beheert), wat de segment-push van helper naar
eigenaar hergebruikt.

Met `app.ister.server.tmp-s3-connection` gezet wordt het push-doel in plaats daarvan de
cluster-gedeelde `TmpStore` (`S3TmpStore`, `tmp/{mediaFileId}/…`): de watcher publiceert afgeleverde
segmenten, playlists en — als laatste, na de pass — de done-markering. De leeskant is een
read-through: elke `HlsService`-lookup kijkt eerst in de lokale tmp-map en haalt daarna de
ontbrekende playlist, markering of het segment uit de opslag daarnaartoe
(`SharedTmpReadThrough.syncFromShared`), zodat de invarianten aan de encoderkant
(done-markeringen, `keep_until`, de lokale sweeps) onaangeroerd blijven en
`HlsController` echte bestanden blijft serveren. De wachtloop voor segmenten haalt tijdens het
wachten twee keer per seconde uit de opslag, zodat een elders geproduceerd segment op dezelfde
manier wordt gevonden als een lokaal. De
tmp-opschoning veegt ook de opslag, één node per run onder een advisory lock; heranalyse
(`deleteHlsCache`) verwijdert de gepubliceerde map ook.
