---
description: Draai de Ister-mediaserver alleen op één computer, zonder PostgreSQL, RabbitMQ of een OIDC-aanbieder te installeren — de modus die de Girens-desktopapp voor je start.
---

# Standalone: één computer, niets ernaast

Een cluster heeft PostgreSQL, RabbitMQ en een OIDC-aanbieder naast de server nodig
([Installatie](02-installation.md)). Wie alleen zijn eigen films op zijn eigen computer wil,
heeft daar niets van nodig. In **standalone-modus** brengt de server alles zelf mee:

| Een cluster heeft | Standalone heeft in plaats daarvan |
| --- | --- |
| PostgreSQL, door jou uitgerold en gemigreerd | Een eigen PostgreSQL, gestart en gestopt met de server, bij elke start gemigreerd |
| RabbitMQ | Wachtrijen binnen het serverproces |
| Een OIDC-aanbieder | Een eigen aanmelding, met accounts en wachtwoorden in de database |
| Configuratiebestanden en omgevingsvariabelen | Instellingen die je in de app kiest |

De desktopapp [Girens](https://ister.app/girens) (Linux, macOS, Windows) levert de server mee en start
hem zo wanneer je bij het aanmelden "Ik heb geen server" kiest. Dit hoofdstuk beschrijft wat
er daaronder gebeurt, voor wie het met de hand wil draaien of wil weten waarom het niet start.

Standalone-modus hoort bij de server in Rust (`rust/`); de Java-server heeft hem niet.

## Starten

```shell
APP_ISTER_MODE=standalone ister-server
```

| Variabele | Betekenis | Standaard |
| --- | --- | --- |
| `APP_ISTER_MODE` | `standalone`, of `cluster` voor een node van een cluster | `cluster` |
| `APP_ISTER_STANDALONE_DATADIR` | Waar alles bewaard wordt | `~/.local/share/ister-server` (Linux), `~/Library/Application Support/Ister/server` (macOS), `%LOCALAPPDATA%\Ister\server` (Windows) |
| `APP_ISTER_STANDALONE_POSTGRESDIR` | De map met `postgres`, `initdb` en `pg_ctl` | `postgres/bin` naast de server, anders het `PATH` |
| `APP_ISTER_STANDALONE_STOPWITHSTDIN` | Stoppen wanneer de standaardinvoer eindigt, zodat de server de app die hem startte nooit overleeft | `false` |
| `SERVER_ADDRESS` | Het adres om op te luisteren | `127.0.0.1` in standalone-modus, elk adres in een cluster |
| `SERVER_PORT` | De poort van de API | `8080` |
| `APP_ISTER_IDP_SETUPSECRET` | Een geheim waarmee alleen het eerste account gemaakt kan worden | geen |

PostgreSQL 19 en FFmpeg 9 moeten als programma's aanwezig zijn; de app levert beide mee. Al
het andere uit [Configuratie](03-configuration.md) geldt zoals voor een cluster, en wat je in
de omgeving zet wint van wat standalone-modus zou kiezen.

### De datamap

| Pad | Wat |
| --- | --- |
| `postgres/data/` | De database |
| `postgres/password` | Het wachtwoord ervan, één keer gemaakt; alleen de server heeft het nodig |
| `postgres/postgres.log` | Het logboek van PostgreSQL |
| `idp/signing-key` | De sleutel waarmee aanmeldingen ondertekend worden |
| `settings.json` | Wat in de app gekozen is |
| `queues.json` | Werk dat wachtte toen de server stopte; bij de volgende start gelezen en verwijderd |
| `cache/`, `tmp/` | De cache- en transcodeermappen |

Maak een reservekopie van de hele map terwijl de server gestopt is. Raakt `idp/signing-key`
kwijt, dan is iedereen afgemeld; raakt `postgres/` kwijt, dan zijn de bibliotheek, de
kijkgeschiedenis en de accounts weg.

## Instellen

Een verse server heeft geen account. `GET /setup` zegt dat (`{"needed": true}`), en één verzoek
maakt de beheerder en meldt die aan:

```shell
curl -X POST http://127.0.0.1:8080/setup -H 'Content-Type: application/json' \
  -d '{"username": "gerda", "password": "correct horse battery"}'
```

Dit werkt **één keer**, en alleen **vanaf de computer waarop de server draait** — niet via een
reverse proxy. Is `APP_ISTER_IDP_SETUPSECRET` gezet, dan moet het verzoek dat ook als
`"secret"` meesturen; de app zet er een, zodat niets anders op de computer voor kan gaan.

## Instellingen

Een beheerder leest en schrijft de instellingen op `/standalone/settings`:

```json
{
  "name": "Thuis",
  "onNetwork": true,
  "address": "http://192.168.1.5:8080",
  "tmdbApiKey": "…",
  "libraries": [
    {"name": "Films", "type": "MOVIE", "folders": ["/home/gerda/Videos/Films"]},
    {"name": "Podcasts", "type": "PODCAST", "folders": []}
  ]
}
```

- `onNetwork` laat andere apparaten in huis bij de server; `address` is waar ze hem bereiken.
  Zonder luistert de server alleen op deze computer.
- `tmdbApiKey` is het API read access token van themoviedb.org. Zonder zijn er geen posters en
  beschrijvingen.
- Het `type` van een bibliotheek is `MOVIE`, `SHOW`, `MUSIC`, `BOOK`, `PODCAST`, `COMIC`, `GAME`
  of `PHOTO` ([Bibliotheken](04-libraries-and-media-layout.md)). Elke soort behalve `PODCAST`
  heeft minstens één map nodig, en een map zit in één bibliotheek.

Instellingen die niet kunnen werken worden geweigerd, met de reden. Geaccepteerde instellingen
worden bewaard, en de server start er binnen hetzelfde proces opnieuw mee; dat duurt een paar
seconden, en de database blijft draaien. Haal je een map uit een bibliotheek, dan wordt die
niet meer gescand; wat erin gevonden was blijft in de database.

Bij elke start worden de mappen van alle bibliotheken doorzocht. Zo verschijnt wat is toegevoegd
terwijl de server uit stond, en ook een map die net is gekozen.

## Accounts

De eigen aanmelding van de server spreekt OpenID Connect onder `/idp/`, dus elke speler meldt
zich aan zoals bij een aanbieder: in de browser, of met een code op een televisie
([Gebruikers](09-users-sharing-and-access.md)). Een beheerder beheert de accounts:

| Verzoek | Doet |
| --- | --- |
| `GET /local-accounts` | Toont de accounts |
| `POST /local-accounts` | Maakt er een: `{"username", "password", "name", "email", "admin"}` |
| `POST /local-accounts/{id}/password` | Zet een wachtwoord: `{"password"}` |
| `POST /local-accounts/{id}/delete` | Verwijdert een account; de laatste beheerder blijft |
| `POST /local-accounts/me/password` | Iedereen wijzigt zijn eigen: `{"currentPassword", "password"}` |

Een wachtwoord heeft minstens 8 tekens. Een nieuw wachtwoord meldt elk apparaat van dat account
af. Na vijf verkeerde wachtwoorden op rij wacht een naam een halve minuut.

De aanmelding is ook zonder standalone-modus te gebruiken, door een klein cluster dat geen
aanbieder wil: zet `APP_ISTER_IDP_ENABLED=true` en `APP_ISTER_IDP_KEYFILE` op een bestand op een
blijvend volume, op elke node hetzelfde. Een aanmelding eindigt op een adres op de eigen
computer van de speler, op het eigen adres van de server, of op een adres uit
`app.ister.idp.redirect-uris`.

## Wat standalone-modus niet doet

- **Geen tweede node.** De wachtrijen zitten in het proces, dus er is niets waar een andere
  node mee kan verbinden. Een computer die een cluster moet helpen, sluit zich bij dat cluster
  aan ([Multi-node](05-multi-node.md)).
- **Geen werk overleeft een crash.** Werk dat wachtte wordt bewaard wanneer de server netjes
  stopt. Na een crash of stroomuitval is het weg; een scan van de bibliotheek vindt wat gemist is.
