# Swarog vs Pragma Engine — porównanie (badanie)

*Data: 2026-12-05. Badanie, nie plan. Pominięto różnicę języka (Rust vs Kotlin) i
łatwości rozszerzania.*

**Źródła:** Pragma: oficjalne strony pragma.gg (docs 2026.3.0, `/engine`,
`/pricing`), czytane 2026-12-05: `/docs/2026.3.0/get-started/overview/engine-architecture`,
`/concepts/authentication/identity-providers`,
`/concepts/multiplayer/in-depth-topics/fleetmanagementoverview`,
`/concepts/commerce/commerce-overview`, `/concepts/sdk/sdk-overview`. Swarog: statusy z
[feature-tracker.md](../roadmap/feature-tracker.md) (stan 2026-11-30), niesprawdzane w kodzie.

**Nie sprawdzono:** strony Pragmy o Game Server Management, portalu, szczegółów
telemetrii, release notes, API reference. Brak czatu/leaderboardów/lobby u Pragmy znaczy
tylko „nie było na przeczytanych stronach”.

## Werdykt

Architektonicznie prawie ten sam pomysł. Funkcjonalnie Pragma jest przed nami w pętli
gry (matchmaking, game instances, alokacja serwerów), w commerce i w liczbie dostawców
tożsamości. My mamy więcej w obszarze social/meta (gildie, leaderboard, wallet, inbox)
i mocniejszy fundament platformy.

## Architektura

| | Pragma | Swarog |
|---|---|---|
| Wdrożenie | jeden plik wykonywalny; na produkcji mikroserwisy na osobnych node'ach | monolit `cmd/server` + każdy moduł jako `cmd/<name>-svc` |
| Podział | Social nodes (konta, friends, presence) / Game nodes (matchmaking, inventory) | dowolny, per moduł |
| Infrastruktura | tylko JVM + MySQL, bez kolejek i cache | Rust + jeden Postgres, bez brokera |
| Transport | WS/HTTP, protobuf/JSON, RPC + notyfikacje push | QUIC/HTTP, push hub WS, edge RPC |
| Rozszerzanie | config → pluginy do wbudowanych serwisów → własne serwisy; SDK generowane z protobuf | moduły + kontrakty `api/<name>/`; brak generowanego SDK dla silników |
| Dystrybucja | pełne źródła, budowane „jak Unreal” | mamy źródła |

Przewaga Swarogu: trwała szyna zdarzeń z exactly-once (Pragma używa AWS SQS do
przetwarzania po meczu), split udowodniony przez splitproof, mTLS między procesami,
RBAC na zasobach (authz), Swarog jako dostawca OIDC (Lore).

## Funkcje

**Mamy, a Pragma nie wymienia na przeczytanych stronach:** gildie (groups),
leaderboard, wallet z księgą, inbox powiadomień i poczty, wysyłka maili, scheduler z
panelem w adminie, audit, review/Lore.

**Mniej więcej remis:**

| Obszar | Pragma | Swarog |
|---|---|---|
| Party | bogatsze: loadouty, late join, drop-in, spięte z matchmakingiem | jest |
| Friends + presence | ma też rich presence | jest |
| Dane gracza | Player Data (KV) | storage (KV z OCC) |
| Live config | jest | jest |
| Portal operatora z rozszerzeniami | jest | jest |
| Metryki | jest | jest |
| Usuwanie konta / GDPR | jest | częściowo: self-delete jest, eksportu brak |

**Luki Swarogu, od najważniejszej:**

1. **Matchmaking + Game Instances + alokacja i połączenie serwera** — rdzeń Pragmy
   (battle royale, extraction, drop-in). My liczymy MMR, ale nie dobieramy graczy.
   Weles to orkiestrator dev; Fleet Service Pragmy też jest tylko do dev, produkcja idzie
   przez zewnętrznego hosta serwerów.
2. **Commerce** — Orders/Fulfillment, entitlements, DLC, chargebacki/zwroty, wbudowane
   pluginy Steam, EGS, Twitch, PS, Xbox. U nas store + IAP ❌.
3. **Dostawcy tożsamości** — Pragma 12 (Steam, PSN, Xbox, Discord, Twitch, Meta, Okta,
   Auth0, Google, Google Workspace, Netflix, Epic), my Epic + Google + guest. Steam i
   Apple ❌.
4. **Bany, kolejka logowania, Limited Access Mode na playtesty** — u nas bany ❌.
5. **Game Data i meta-gra** — katalog contentu, progresja, questy, battle pass. U nas
   statystyki, achievementy, battle pass ❌; inventory uproszczone.
6. **Telemetria z analityką i dashboardami** — u nas transport + audit, analityki brak.
7. **SDK Unreal (4.27, 5.0–5.8) i Unity** generowane z IDL, łącznie z własnymi
   serwisami klienta. My: tylko klient C#.
8. **Strona produktowa** — Player Portal, symulator load-testów dla klientów, 24/7 live
   ops, case'y produkcyjne (deklarują 428 666 CCU przy WARDOGS 2026, klienci m.in.
   Bungie, EA, Remedy — marketing, niezweryfikowane).

## Cennik Pragmy (oficjalny, 2026-12-05)

- 30 dni triala bez karty.
- Live Service: od 6 000 $/mies. (platforma, hosting, analityka, wsparcie Standard,
  1 000 $/mies. kredytów chmurowych); licencja wg użytych funkcji, po starcie
  rozliczenie wg użycia.
- Analityka: 2 mln zdarzeń/mies. gratis, potem 25 $ za milion.
- Start produkcyjny wymaga wsparcia Pro; Enterprise wycena indywidualna.

## Kolejność, gdyby celem był parytet z Pragmą

Matchmaking + game instances → commerce/entitlements + Steam → bany. To dokładnie
to, co Pragma sprzedaje jako core. Propozycja do rozmowy, nie decyzja.
