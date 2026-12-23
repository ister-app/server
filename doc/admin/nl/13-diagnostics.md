---
description: "Diagnose van een Ister-mediaserver als admin: dead-lettered events bekijken, opnieuw afspelen en weggooien zonder RabbitMQ aan te raken."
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
| `scan.outcome` | `PICKED_UP`: een scan pakt het bestand op, `scan.scanners` zegt welke scanner en `scan.recognition` wat er uit het pad is gelezen (titel, jaar, seizoen, aflevering, artiest, …). `FOLDER_NOT_SCANNED`: de scan stopt bij de map in `scan.prunedAt`, meestal omdat de naam niet in de indeling uit [Naamgevingsconventies](08-naming-conventions.md) past (een showmap zonder jaar, een puntmap). `UNSUPPORTED_FILE`: geen scanner van dit library-type neemt dit soort bestand hier. `GAME_TREE_FILE`: een bestand binnen een PS3- of Steam-game, dat geen eigen rij heeft. Voor een map: `FOLDER_SCANNED` of `FOLDER_NOT_SCANNED`. |
| `rows` | Wat de database voor het pad heeft: de media file (met het aantal streams: `0` betekent dat hij nooit is geanalyseerd), een afbeelding, een ondertitel of NFO, een foto, of een game in mapvorm. Ontbreekt helemaal: geen scan heeft het bestand geregistreerd. |
| `item` | De film, aflevering, track, het boek, het hoofdstuk, de podcastaflevering of de game waar het bestand bij hoort, met één `metadata`-regel per taal en het aantal `images` per type. Een lege `metadata`-lijst betekent dat het ophalen van metadata nooit is gelukt. |
| `deadLetters` | Mislukte events die dit pad of een van de id's hierboven noemen (hooguit 20, uit de eerste 1000 van de queue). |

Veelvoorkomende uitkomsten: `PICKED_UP` zonder `rows` betekent dat het bestand na de laatste scan
is toegevoegd, dus draai `scanLibraries`. `rows` zonder `item.metadata` en met `deadLetters`
betekent dat het ophalen is mislukt; de fout staat in de dead letter. `file.exists: false` met
`rows` betekent dat het bestand is verwijderd of hernoemd en de rij is achtergebleven.

Voor een fotolibrary stopt het antwoord bij de rij: foto's zijn van hun eigenaar, en ook hier
krijgt een admin de inhoud niet te zien.
