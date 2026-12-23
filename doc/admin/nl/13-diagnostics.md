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
