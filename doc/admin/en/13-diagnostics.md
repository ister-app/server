---
description: "Diagnosing an Ister media server as an admin: inspecting, replaying and discarding dead-lettered events without touching RabbitMQ."
---

# Diagnostics

The tools in this chapter answer "what went wrong, and where?" from the API, so that you do not
need `kubectl`, `psql` or `rabbitmqctl` for routine triage. All of them are **admin only**.

## Dead-lettered events

An event whose handler keeps failing ends up in the dead-letter queue
([Maintenance and troubleshooting](07-maintenance-and-troubleshooting.md)). Three GraphQL
operations work on that queue:

| Operation | What it does |
| --- | --- |
| `deadLetters(limit)` | Lists the waiting events, oldest first (default 100, at most 1000): id, event type, the queue it failed on, the error message and stack trace, when it happened, and the event's JSON payload. Reading changes nothing. |
| `replayDeadLetters(filter)` | Sends events back to the queue they failed on. Without a filter: all of them. |
| `discardDeadLetters(filter)` | Throws events away for good, for example events for media that has been removed since. An empty filter (`{}`) selects everything. |

A filter has three optional conditions, `ids`, `eventType` (for example `MovieFoundData`) and
`queue`; an event must meet every condition that is set. A typical round:

```graphql
query { deadLetters(limit: 50) { id eventType queue errorMessage occurredAt payload } }

mutation { replayDeadLetters(filter: { eventType: "EpisodeFoundData" }) }

mutation { discardDeadLetters(filter: { ids: ["5d0c…"] }) }
```

Things to know:

- Stack traces and payloads are cut off at 8000 characters in the list; the queue keeps the whole
  message.
- Events that were dead-lettered by an older server version carry no id and no time. They get a
  hash of their payload as id, so two such events with an identical payload share one and are
  selected together.
- A selective replay or discard takes every waiting event off the queue once and puts the ones
  it was not asked about back at the end, in their original order. Do not run two of them at the
  same time.
- An event that fails again after a replay simply dead-letters again, with a new id.
