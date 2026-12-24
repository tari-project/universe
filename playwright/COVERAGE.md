# QA Suite → Playwright Coverage Map

Cross-reference between the manual QA suite
(`internal-handbook/engineering/universe/qa-test-suite.md`, v2.0) and this
Playwright e2e suite. Statuses:

- **automated** — covered by a spec in `playwright/tests/`
- **partial** — the automatable core is covered; the remainder stays manual
- **manual** — cannot be automated in this harness (reason given)

The harness drives the real Tauri backend on **localnet** with the frontend
in a browser (Tauri APIs shimmed, events bridged over the remote-ui
WebSocket). Anything that needs OS installers, real networks/exchanges,
external services (Airdrop OAuth, Metabase, pools), other devices, or OS
power events stays manual.

## §1 Install & First Run — manual

Installer/updater behaviour (exe/msi, VC++ dependency modal, manual/auto
update, seed survival across update) is packaging-level and outside the
browser harness. **Startup** itself is covered: every run boots the real
backend and `02-mining-flow` asserts the app reaches a ready miner.

## §2 Mining Core

| QA item | Status | Where |
|---|---|---|
| Start / stop / restart mining | automated | `02-mining-flow` |
| Pause 2h/8h → countdown chip, Resume immediately | automated | `06-pause-and-schedule` |
| "Pause until restart" behaves as stop | automated | used by every stop (`clickStopMining`) |
| Timed pause cleared by app restart | manual | needs a backend restart mid-suite |
| Pause on battery | manual | OS power events can't be simulated |
| Schedule: modal, save, countdown, replace, delete, pause toggle | automated | `06-pause-and-schedule` |
| Schedule: start/end edge transitions | automated (@heavy) | `06-pause-and-schedule` — waits out a real 5-min boundary |
| Schedule: persists across restart / boot-inside-window | manual | needs a backend restart |
| Modes Eco/Turbo | automated (@heavy) | `02-mining-flow` |
| Mode Ludicrous | manual | RandomX fast-mode dataset exceeds CI memory (see 02 notes) |
| Custom mode: sliders + retention | automated | `06-pause-and-schedule` (UI-level: save & re-open) |
| CPU mining tile runs/stops | automated | `02-mining-flow` (hashrate helpers) |
| GPU mining | manual | no GPU miner on macOS; needs capable Win/Linux hardware |
| Process health: miner killed → auto-restart | automated | `02-mining-flow` (xmrig kill) |
| Block time resets per block | manual | timing-sensitive; low value vs flake risk |
| Block height updates while mining, stops when stopped | automated | `02-mining-flow` + `07-wallet-basics` |
| Block height matches block explorer | manual | no explorer for localnet |
| Mining proof / telemetry in Metabase | manual | external service; telemetry disabled in test profile |
| Join Airdrop | manual | external OAuth in a real browser |

## §3 Wallet Basics

| QA item | Status | Where |
|---|---|---|
| Balance shows; survives reload | automated | `07-wallet-basics` (page reload ≈ reopen) |
| Balance updates when winning blocks | automated | `02-mining-flow` |
| Eye icon hides/shows balance | automated | `07-wallet-basics` |
| History defaults to All activity; filters Rewards/Transactions | automated | `07-wallet-basics` (+ Transactions filter in `04-send-flow`) |
| Rewards widget: open, totals, hide | automated | `07-wallet-basics` |
| Rewards hover: Flex & Invite / playback animation | manual | hover-only framer-motion controls are unreliable headless; playback is visual |

## §4 Send & Receive (secured wallet)

| QA item | Status | Where |
|---|---|---|
| Send: validation, review, broadcast, history, details, copy raw, completion | automated | `04-send-flow` |
| Block-height link opens explorer | manual | no explorer for localnet |
| Receive: modal, QR, Base58⇄emoji toggle, copy address | automated | `08-receive-and-sync` |
| Receive funds via QR scan from another device | manual | needs a second device; self-send in `04` proves receipt |

## §5 Security PIN — automated

`01-wallet-integrity.spec.ts` creates the PIN before mining rewards arrive.
The test seed is backed up in the fixture, so the funded wallet stays secured.
`95-security-pin.spec.ts` tests the PIN gates after the other app flows.

| QA item | Status |
|---|---|
| PIN setup: create, wrong confirm error, re-create, success | automated |
| Send gated by PIN (wrong PIN error → correct PIN proceeds) | automated |
| Seed words reveal gated by PIN | automated |
| Monero seed words gated by PIN | automated — `96-pin-recovery` (the fixture owns a generated Monero wallet) |

## §5b PIN recovery — automated, runs right after the PIN spec

`96-pin-recovery.spec.ts`, the guards from #3361. It runs between
`95-security-pin` and `98-wallet-import`, and hands the
PIN back as `TEST_PIN` so the specs after it are unaffected.

The fixture profile owns a **generated** Monero wallet: `global-setup`
pre-seeds `TEST_MONERO`'s plaintext 32-byte seed into the Monero credential
file and records its address with `monero_address_is_generated: true`. That
is what makes the Monero seed reveal and the Monero half of `forgot_pin`
reachable at all.

| QA item | Status | Where |
|---|---|---|
| `create_pin` refused when a PIN already exists | automated | `96-pin-recovery` (no UI route left, so the command goes through the remote-ui shim) |
| Forgot PIN with another wallet's Monero words: error, nothing changes | automated | `96-pin-recovery` |
| Forgot PIN with the right Monero words: Monero wallet kept, both seeds readable under the new PIN | automated | `96-pin-recovery` |
| Forgot PIN with no Monero words: button says so, Monero wallet replaced, Tari seed intact | automated | `96-pin-recovery` |
| Legacy credential purge gate | manual | needs an app relaunch mid-suite |

## §6 Settings Sweep

| Tab | Status | Where |
|---|---|---|
| General (toggles, language, theme, visual mode, app info, reset dialog) | automated | `05-settings` |
| General: auto-start actually starts on boot; reset actually deletes dirs | manual | machine-level side effects |
| Airdrop | manual | external service |
| Wallet: addresses shown + copyable, seed words hidden→reveal, Monero address | automated | `01-wallet-integrity` + `09-settings-sweep` (the Monero address is asserted against the pre-seeded `TEST_MONERO` wallet) |
| Wallet: Refresh wallet history rescan | manual | long rescan, destructive to suite timing |
| Mining: CPU/GPU/mine-on-startup/battery toggles | automated | `09-settings-sweep` |
| Mining on startup honoured across restart | manual | needs backend restart |
| Mining Pools: sections, per-pool stats/config UI, toggles | partial | `09-settings-sweep` asserts UI; real pool connections are external, never enabled in tests |
| Connections: node config, network, peers list | automated | `09-settings-sweep` (display; switching node type is disruptive → manual) |
| MCP server: enable, token redacted, port status | automated | `10-mcp-server` |
| MCP server: reveal/copy token (PIN), tier toggles, agent HTTP calls, approval dialog | automated | `95-security-pin` (needs the PIN) + `10-mcp-server` |
| Experimental: master toggle reveals Debug/Versions/Tor sections | automated | `09-settings-sweep` |
| Experimental: Tor actually off/on across network | manual | Tor disabled in test profile; network-level verification |
| Release Notes: renders, latest expanded, collapse/expand | automated | `09-settings-sweep` (tolerates offline fetch failure) |

## §7 Peripheral

| QA item | Status | Where |
|---|---|---|
| Exchange miner: switch, hidden balance, swap back, mining after | manual | sidebar entry point removed; selector only reachable from admin UI |
| Swaps UI (never execute) | manual | quote/wallet-connect services don't exist on localnet |
| Bridging | manual | needs mainnet funds + MetaMask |
| Wallet Connect / Aurora | manual | needs mobile device |

## §8 Wallet Import — automated, runs second-to-last

`98-wallet-import.spec.ts`. Import replaces the active wallet and its
history, so it runs after every history-dependent test (after
`95-security-pin` and `96-pin-recovery`, before `99-shutdown`). It types `SECOND_WALLET`'s seed
words into Settings → Wallet, confirms the "Import new wallet" dialog,
answers the PIN gate, and asserts the active address switches to the
imported wallet's — in both the settings field and the Receive modal.

`SECOND_WALLET` (in `helpers/test-wallet.ts`) is a fresh localnet wallet
generated once via `CipherSeed::random()` through the same derivation the
app uses on import (`SeedWordsWallet` → `KeyManager` →
`TariAddress::new_dual_address` on LocalNet), so its address is exactly
what the app produces. Recent birthday → fast scan; no history, which is
fine because import runs last.

| QA item | Status | Where |
|---|---|---|
| Import replaces the wallet; address updates to the imported wallet | automated | `98-wallet-import` |
| Balance updates to the imported wallet after scan | manual | fresh wallet has no funds; the address switch is the deterministic signal |
| Importing an *old* wallet (hours-long scan) | manual | impractical to automate; fresh-wallet trick used instead |

## §9 Shutdown — automated, runs last

`99-shutdown.spec.ts`. Starts mining to bring the sidecars up, then drives
the app's own graceful-quit command (`exit_application`) and asserts the
app process **and** every sidecar exit. The app is spawned detached (its
own process group), so the check is name-agnostic: after the quit, the
app's process group must be empty. A lingering sidecar fails the test with
the offending process names, rather than being silently reaped by teardown.

| QA item | Status | Where |
|---|---|---|
| Graceful quit stops node, proxy, wallet, xmrig (+ tor/GPU when present) | automated | `99-shutdown` |
| Windows process-tree teardown | manual | the pgid check is POSIX-only (`test.skip` on win32) |


## Local L2 suite

The common suite stays in `tests/` and runs with `pnpm playwright`. It never
starts the L2 infrastructure. The separate suite uses `playwright.l2.config.ts`
and a fresh localnet profile:

```sh
pnpm install --frozen-lockfile
pnpm --dir playwright exec playwright install --with-deps chromium
TARI_NETWORK=localnet pnpm playwright:l2
# Optional browser modes:
TARI_NETWORK=localnet pnpm playwright:l2:headed
TARI_NETWORK=localnet pnpm playwright:l2:ui
```

Install the same Rust, protobuf, and Linux build dependencies as the common
suite. The first run builds the app in test mode and downloads/builds the swarm
and all managed binaries. `SKIP_BUILD=1` reuses an app already built with
`TARI_NETWORK=localnet` and `--features test-mode`. `KEEP_TEST_DATA` and
`SKIP_BACKEND` are rejected because this suite owns its chain and profile.

The swarm comes from the exact SDK git revision in `src-tauri/Cargo.toml`.
Its binary cache is `target/l2-swarm-cache/<revision>/` (override the parent
with `L2_SWARM_CACHE`). CI caches it by revision. The swarm owns L1, registers
validators, mines activation epochs, and funds TEST_WALLET before the app is
started against the discovered remote base node and local indexer. Localnet
has no default remote indexer. Ports 18080 and 18140 through 18200 must be free,
alongside the app's 1420/9515. The base node starts its allocation at 18140 so its wallet HTTP API is 18142, matching the app's existing LocalNet remote HTTP endpoint. Setup verifies that allocation before launching the app; gRPC is read from the swarm instance list. Teardown stops the app and swarm process groups,
including setup failures. Swarm stdout is retained under `test-results-l2/`.

| Flow | Spec | Assertion |
| --- | --- | --- |
| PIN and enable | `tests-l2/01-setup.spec.ts` | UI opens an unlocked localnet Ootle wallet |
| Burn | `tests-l2/02-burn.spec.ts` | L1 history and debit of the fixed burn amount |
| Claim | `tests-l2/03-claim.spec.ts` | Positive L2 credit no larger than the burn, claim activity |
| Send | `tests-l2/04-send.spec.ts` | App debit and exact walletd credit |
| Receive | `tests-l2/05-receive.spec.ts` | Exact app credit from walletd, incoming activity |
| Convert | `tests-l2/06-convert.spec.ts` | Unshield then shield moves the exact amount between L2 balances |

Files run in numeric order with one worker and no retries. Burn state carries
to Claim, and Claim funds Send/Receive. Mining advances confirmations through
the swarm API; bounded condition polling observes readiness and balances.
Reports and traces are separate: `playwright-l2-report/` and `test-results-l2/`.
To run the fast swarm helper contracts, use
`pnpm exec vitest run --config playwright/vitest.l2.config.ts`.
