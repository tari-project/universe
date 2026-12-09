🚀 TARI UNIVERSE v1.6.24: Steady Currents

_December 9, 2026_

🔄 Rolling out via auto-update

> ⚠️ **HEADS UP: TARI to wTARI isn't switched on yet.** The bridge in this version knows how to wrap TARI to wTARI on Base, but that route is _not turned on yet_. Until it is, the bridge shows a yellow "coming soon" notice. We'll tell you here when it's live. XTM to wXTM works as normal.

Hey Tari fam,

A month of fixes in this one. Bridge wraps finally update on their own, the L2 wallet can lean on more than one indexer, the built-in wallet got a big round of scanning fixes, and a pile of smaller things you told us about are sorted.

✨ WHAT'S FIXED

- 🌉 **Bridge wraps update on their own** – A wrap in your wallet history stayed "pending" until you restarted Tari Universe, even after it had minted. The bridge finishes a wrap 20 to 100 minutes after your payment confirms, and we only ever checked once. Now we keep checking until it's done. Wraps are also matched to the bridge by a one-way reference instead of your payment ID, and long bridge histories load page by page.
- 🌐 **More than one L2 indexer** – Nearly all L2 wallet traffic was going to a single indexer. The wallet now starts on one of two at random and moves to the other if the first keeps failing. You can also list your own indexers in the L2 settings, one per row.
- 🛡️ **Your balance only counts coins you can spend** – Someone who knew your address could send you coins they could quietly take back, or coins that could never be spent at all. Those showed up in your balance, and sends that picked them failed. The wallet now only counts coins that are truly yours to spend.
- 💼 **Wallet scanning fixes** – The built-in wallet library got a big round of fixes to how it reads the chain. Reorgs and re-read blocks no longer double count, and if you restored a wallet that had burned XTM, those burns can't show up as balance anymore.
- 📊 **The L2 transaction count moves again** – The Transactions tile on L2 Activity sat at "90K" from 90,000 all the way to 99,999, and a few of you thought it had frozen. It shows two decimals now, like 90.81K.
- ⏰ **Scheduled mining switches modes properly** – If a scheduled window started while you were already mining, the UI showed the new mode but the miners kept the old settings. They restart with the new mode now (only when the mode actually changes).
- 🛡️ **CPU mining starts after a miner update on Windows** – Windows Defender could quarantine a new miner while it was still downloading, so updating XMRig failed and CPU mining wouldn't start. Tari Universe now keeps Defender off each miner's folder while it downloads and installs, like it did before v1.6.21. That covers the extra files a miner ships with too, like XMRig's WinRing0 driver, which it needs for full RandomX speed.
- 🌉 **Bridge tidy-up** – The "TARI to wTARI coming soon" notice is now a yellow warning you can't miss, and it comes back after the daily limit message instead of staying hidden. "Bridge TARI to wTARI" no longer wraps one word per line and gets cut off in your bridge history.
- 🔒 **No more phantom PIN prompt** – Opening L2 while the wallet was still loading could ask you to create a PIN you already had, then fail with "A PIN is already set for this wallet". We now wait until we actually know.
- 🌊 **Slow L2 sends stay put** – If an L2 send took longer than 30 seconds, we could free its coins while the network was still working on it. It now shows as pending and keeps them locked until it settles.
- 📋 **Copy works in the Flatpak on Wayland** – In the Linux Flatpak under Wayland, every copy button silently did nothing, the seed words screen included. That's fixed, without widening the Flatpak's permissions. Heads up: if you copied your seed words there and later pasted nothing, back them up again.
- 🤖 **MCP port feedback** – If the MCP port is already taken, the settings panel now tells you and lets you pick another one, instead of quietly failing.
- 🎨 **Settings tidy-up** – The airdrop invite code box is gone, the Airdrop tab hides when you're logged out, and lolMiner shows up as lolMiner in the app versions list.
- 🔧 **Under the hood** – Updated the Tari base node and wallet to v6.3.0, the bridge to v0.6.2, XMRig to v6.27.0 (about 8% faster RandomX on an Apple M4 in XMRig's own testing) and the Layer 2 libraries to tari-ootle v0.57.0. The L2 availability check on mainnet now also runs in the app's backend, not just the UI. Cleared a few dependency advisories (DOMPurify, cross-spawn, ws, i18next).

Thanks for the bug reports, keep them coming. 💜🐢

---

🚀 TARI UNIVERSE v1.6.23: L2 Claim Update

_November 10, 2026_

✨ WHAT'S FIXED

- 🌊 **L2 claims updated** – The Ootle updated how burns are claimed on L2, and Tari Universe now matches it.
- 💸 **Claim fees checked locally** – The fee for a claim is now worked out by Tari Universe itself instead of being taken from the network's quote, so an overpriced quote can't eat into your claim.
- 🔧 **Under the hood** – Updated the Layer 2 libraries to tari-ootle v0.52.0.

---

🚀 TARI UNIVERSE v1.6.22: Windows GPU Mining Fix

_November 7, 2026_

✨ WHAT'S FIXED

- 🪟 **GPU mining starts on Windows again** – Since v1.6.21, GPU mining on Windows could refuse to start with "Failed to update stale firewall rule:" and nothing after the colon. We were sending Windows a firewall command it rejects, then throwing away the error it gave back. Old firewall rules for your miners are now deleted and replaced, and Block rules are left alone.
- 🌊 **The L2 panel opens** – Unlocking the L2 wallet waited on the Ootle indexer, which stays off until launch, so the panel failed with "indexer could not be reached". It opens without the indexer now.
- 💰 **L2 balances say TARI** – The L2 wallet called its token XTR. It's TARI now. Your L1 balance is still XTM.
- 🔑 **Starting over after a manual wipe** – If you reset Tari Universe by deleting its folders, your system keychain still held the old keys, so the next launch got stuck on a "config_wallet.json is missing" dialog with no way forward. That dialog now has a **Start fresh with a new wallet** button, which sets up a new wallet right there, no restart needed.
- 🔧 **Under the hood** – Updated the Layer 2 libraries to tari-ootle v0.50.1, so sends and claims keep working when the Esmeralda testnet moves to Ootle protocol V1 on November 8.

---

🚀 TARI UNIVERSE v1.6.21: Twin Tides Part 2 – Landfall

_November 6, 2026_

🔄 Rolling out via auto-update

Hey Tari fam,

Twin Tides put the Layer 2 wallet on testnet. This one brings it to mainnet, sort of: the Ootle mainnet isn't live yet, so for now you get a countdown and a Burn button. Alongside that, TARI.Miner learned AMD, Tor got the update the network now insists on, and we've squashed a long list of wallet bugs.

✨ WHAT'S NEW

- 🌊 **Layer 2 on mainnet, nearly** – The L2 button in the sidebar now opens on mainnet, but the Ootle itself hasn't launched. So what you'll see is a countdown to launch, a running total of XTM burned so far, and a Burn button. Burns work today: burn from your Tari wallet now and claim it on L2 once the Ootle is up. Send and Receive stay greyed out until then. When it launches we flip a switch on our side and the full wallet appears, no update needed. We're turning the panel on gradually, so if a friend has it and you don't yet, it's coming.
- 🧾 **Save your burn proofs** – You need the proof from a mined burn to claim it later. Hover the burn in your list (or open its details) and click **Save proof** to put a copy somewhere safe. Tari Universe keeps its own copy too.
- 🎮 **TARI.Miner on AMD** – TARI.Miner now mines on AMD cards (RDNA2, RDNA3 and RDNA4). It also asks the miner itself which GPUs you have instead of `nvidia-smi`, which fixes detection on AMD rigs and on Flatpak installs without the NVIDIA extension.
- 💸 **The real fee before you send** – The review screen and PIN dialog now show the actual network fee for a send. **Max** fills in an amount that actually goes through, fee included.
- 💤 **Stalled sends can be abandoned** – A send or burn the network never picked up gets a "Stalled" chip and an abandon option (PIN required). A send the node hasn't accepted yet says so, so you don't send it twice.
- 📜 **Live transaction details** – Output status in a transaction's details used to be frozen at the moment it was saved. It now shows the live state and refreshes while the panel is open.

✨ WHAT'S FIXED

- 🔒 **Security hardening** – The PIN key for your Monero seed is now derived with Argon2id, PIN lockouts can't be dodged by rolling the clock back, changing your exchange or Monero payout address now asks for your PIN, config files are owner-only on Linux and macOS, and downloaded binaries (miners, Tor, the node) are checksum-verified before extraction and again at launch.
- 🤖 **MCP tokens moved to your credential store** – Heads up for MCP users: existing tokens are cleared by this update and the server stays off until you issue a new one. Your port and limits are kept.
- 🧅 **Tor 0.4.9 on Windows and Linux** – Since 28 October the Tor network turns away older clients. macOS got the new Tor in v1.6.19; Windows and Linux get it now. Heads up: a new binary can trigger a fresh antivirus false positive, so check your exclusions if Tor won't start.
- 💼 **A blank Monero address no longer breaks loading** – Clearing the Monero address in Settings > Advanced left you with a "config_wallet.json is incomplete" dialog and no CPU mining. The address is optional now, and we derive it from your Monero seed when we can.
- 🏦 **Payment IDs, round three** – If a deposit address carries its own payment ID, the review screen now shows the ID that will actually be sent. IDs are capped at 140 bytes, and a burn memo that's too long is refused before any funds are locked.
- 🔁 **External address sticks** – Pointing Tari Universe at an external Tari address used to reset on restart. Fixed.
- 🪟 **Reset works on Windows** – A full reset could fail on Windows because the wallet database was still open when we tried to delete it. We now close the wallet first. A reset that keeps your wallet keeps your L2 wallet too, and if a reset fails you get a Restart button instead of nothing.
- 🌐 **Node sync that finishes** – A local node could never report "synced" during startup because of a zero-difficulty check, and a remote node that hadn't finished syncing could crash the app. Both fixed.
- 🙈 **Less in the logs** – Amounts, destinations, claim keys and payment IDs no longer land in the logs that go into support bundles.
- 🇨🇳 **Chinese plurals** – Our Chinese locale was filed under `cn`, which isn't a real language code, so plurals quietly followed your OS language. It's `zh` now.
- 🔧 **Under the hood** – Updated the built-in wallet to minotari v0.6.0 and Ootle to v0.49.2. Old L2 stores migrate in place. We cleared eight Dependabot advisories, removed the old Sync with Phone feature and the "Mine directly to an exchange" box (the exchange picker is still there), and added end-to-end tests for the L2 wallet. A copied seed phrase now clears from your clipboard after 60 seconds. Seed backup exports from this version are v3 and won't import into older versions.

Thanks for the bug reports, keep them coming. 💜🐢

---

🚀 TARI UNIVERSE v1.6.20: Deposit Reference Fix, Part Two

_October 29, 2026_

✨ WHAT'S FIXED

- 💸 **Payment IDs that aren't text** – v1.6.19 read the payment ID in a deposit address as text, so some IDs failed with "Destination address contains a non-text payment ID". Tari Universe now sends the payment ID exactly as it is in the address.
- 🔧 **Under the hood** – Updated the built-in wallet to minotari v0.5.2. It refuses a payment ID too large to send before reserving any funds, and your transaction history now shows the payment ID that was actually sent.

---

🚀 TARI UNIVERSE v1.6.19: Deposit Reference Fix

_October 29, 2026_

✨ WHAT'S FIXED

- 💸 **Exchange deposits keep their payment ID** – When a deposit address includes a payment ID, Tari Universe now puts it in the transaction output. Exchanges can use that ID to match your XTM deposit to your account.
- 🧅 **macOS node keeps its Tor connection** – Since 28 October the Tor network requires a newer Tor than the one built into the node on macOS, which made the node stop seconds after starting. The node now ships Tor 0.4.9.15 (tari v6.3.0-pre.2).
- 🔧 **Under the hood** – Updated the built-in wallet to minotari v0.5.0, and the node, merge mining proxy and Tari libraries to v6.3.0-pre.2.

If an earlier deposit was not credited, keep its transaction details and contact the receiving exchange. This update does not change payments already on-chain.

---

🚀 TARI UNIVERSE v1.6.18: Twin Tides

_October 27, 2026_

🔄 Rolling out via auto-update

Hey Tari fam,

This is a big one. It's the first release since The Confluence to carry everything we've been building through the summer, so it sat on the dock a while.. and the boat is full. Your wallet now lives inside Tari Universe, the open-source TARI.Miner joins the GPU lineup, Linux gets a proper home again with Flatpak, and the first Layer 2 wallet is here to play with on testnet. Two tides, one Universe.

✨ WHAT'S NEW

- 💼 **Your wallet moved in** – The Tari wallet used to run as its own program next to Tari Universe. It now runs inside the app, so that's one less process to start, sync and keep alive. Your seed words, balance and history come along exactly as they were.
- ⛏️ **Open-source GPU mining** – TARI.Miner, the open-source C29 miner, is now a choice in Settings next to lolMiner. It's NVIDIA-only for now and mines on one GPU at a time. Open source, so anyone can read exactly what's running on their card.
- 🌊 **A first look at Layer 2 (testnet only)** – Picture this: a second wallet, on a second layer, right next to your first. The Ootle Layer 2 wallet is in the Esmeralda (testnet) build attached to this release. It isn't on mainnet yet, so your mainnet app won't show it. In the testnet build, click the new L2 button in the sidebar and enter your PIN (or set one up first) and you get a balance, a QR code to receive, sends, and burns from your Tari wallet that you can claim on L2. Turn on **Allow wallets to be side by side** in Settings to watch both tides at once. Bug reports very welcome!
- 🐧 **Linux is back, via Flatpak** – One bundle for every distro, with CPU and GPU mining included. Grab `tari-universe-1.6.18-x86_64.flatpak` from the release and run `flatpak install` on it. Heads up: it doesn't auto-update yet, so grab the new bundle when a release lands.
- 🖥️ **Start quietly in the tray** – New in Settings: **Show window on startup**. Turn it off and Tari Universe launches straight to the tray and gets mining without popping up a window.
- 📊 **Active Nodes, not Active Miners** – The active miners count on the mining screen was unreliable, so we swapped it for active nodes, which comes from a better-maintained source and lines up with the number on the explorer.

✨ WHAT'S FIXED

- 🔐 **Extra protection for your seed words** – We've added more safeguards around your seed. Saving it or resetting your PIN now keeps your existing seed safe until the new one is fully in place, Tari Universe checks for a wallet you already have before it ever creates a new one, and if your seed can't be read at startup you'll hear about it right away. Config files are now saved in a single step too, so they stay intact even if your computer shuts down mid-save.
- 💸 **Sends show up once** – A send that hadn't been mined yet was being marked confirmed a few seconds after you sent it, and then showed up twice in your history once it actually landed in a block. That's fixed. And with no PIN set, you now confirm a send once, not twice.
- 📜 **No more flickering history** – Your transaction list (and the "No transactions" pill) would blink in and out every time the wallet refreshed in the background. It now sits still.
- 🎮 **GPU mining only where it can actually mine** – Integrated GPUs were being offered GPU mining and then failing. We now ask lolMiner whether your GPU can really mine C29 before offering it. The GPU pool toggle also locks, with a reason, when none of your installed GPU miners can mine solo.
- 🛡️ **Tighter security around tapplets** – Messages from apps running inside Tari Universe (like the Bridge) are now checked to come from where they claim to, and we closed one path where a send could go out without you agreeing to it.
- 🙈 **Your secrets stay out of logs** – Support bundles, debug logs and telemetry no longer carry secrets, your user name or raw config values. We also removed an old fallback that could keep a credential in plain text after it moved to your keychain.
- 🌐 **Remote nodes on :443 work** – If you pointed Tari Universe at a remote node with an address like `https://node.example.com:443`, it was rejected for "needing a port" even though it had one. Now it's accepted.
- ⏰ **Timers that keep time** – The wallet sync countdown now starts once there's an estimate to count down from, countdowns no longer stack on top of each other, and a clock that's slightly off can't make the block timer go negative.
- 🔁 **A more patient node** – If your node hit a config error while starting up, Tari Universe gave up. It now cleans up and tries again.
- 🪟 **No more crash loop on Windows** – A handful of Windows machines on the 1.6.17 preview hit a stack overflow a minute or so after every launch, and then again on the next launch. Windows gives the main thread far less stack than macOS and Linux do, so we've raised it to match and lightened what that thread carries. If you were stuck in that loop, this build is for you.
- 🐧 **Flatpak that starts every time** – The Flatpak crashed on launch when it couldn't reach the system's login service, when there was no display to draw on, and when the terminal that started it had gone away. All three now log and carry on, or exit with a plain message, instead of panicking.
- 💼 **A way back in after a damaged wallet config** – If your wallet config got corrupted (usually a stray byte from a crash mid-save on an older version), Tari Universe refused to create a new wallet on every launch and left you with nowhere to go. It now pulls your wallet id out of the damaged file and restores it when your seed is still in the keychain. If it can't, the dialog shows you where the file went and offers a **Start fresh** button once you've backed up your seed words. Nothing is deleted; the old files move to a `recovery` folder next to the config.
- 🔧 **Under the hood** – Updated to Tari v6.0.1-pre.2 and Ootle v0.44, vendored OpenSSL into the macOS build, updated TARI.Miner to v1.1.8, refreshed the TLS stack and bundled root certificates along with zip, zstd and friends to clear every dependency advisory we could reach, stopped sending Sentry reports for problems on your machine that we can't fix (full disks, flaky downloads and friends), and built out end-to-end tests that now cover most of our manual QA checklist.

Thank you for your patience while this one came together. You are Tari. We are ALL Tari 💜🐢

---

🚀 TARI UNIVERSE v1.6.15: Hotfix – The Confluence Part 4

_October 1, 2026_

🔄 Rolling out via auto-update

This one's a security update. It fixes a bug in the wallet, and we'd like everyone on it. The bundled node, wallet and merge mining proxy move up to Tari v6.0.1-pre.2 to carry the fix. Nothing changes in how you mine. 💜🐢

---

🚀 TARI UNIVERSE v1.6.14: Hotfix – The Confluence Part 3

_September 22, 2026_

🔄 Rolling out via auto-update

The hard fork already happened, back in v1.6.13, so if you updated before it landed you sailed straight through. If you didn't, your node is holding a copy of the chain the new rules don't agree with, and this release migrates that database for you: expect a "Migrating Database" step on first launch with a block counter ticking up, and on a node with the full chain it is not a fast one. Your wallet, your balance and your rewards aren't touched by any of it, this is only the node's copy of the chain. 💜🐢

---

🚀 TARI UNIVERSE v1.6.13: Hotfix – The Confluence Part 2

🔄 Rolling out via auto-update

Hey Tari fam,

Short one. There's a hard fork coming to the Tari network, and this release gets Tari Universe ready for it. The bundled node, wallet, and merge mining proxy move up to Tari v5.7.0-pre.10, and the Tari libraries the app builds against moved up to match.

Nothing changes in how you mine today. Please update before the fork lands. 💜🐢

---

🚀 TARI UNIVERSE v1.6.12: The Confluence

🔄 Rolling out via auto-update

Hey Tari fam,

This release is a first for us: it includes contributions from the wider Tari community. Thank you for building this alongside us. 💜

✨ WHAT'S NEW

🌐 **Connect to your own node** – Running your own Tari base node? You can now point Tari Universe straight at it. Head to Settings → Node Configuration, pick Remote (or Remote & Local), and drop in your node's address. Perfect for anyone who wants full control over what they connect to.

🌉 **A more reliable Bridge** – The Bridge used to depend on a single gateway that could go down and take your balances and transfers with it. It now falls back across multiple gateways automatically, so a hiccup on one no longer stops the Bridge — and we can fix outages on our end without you waiting for a new update.

🧹 **Reclaim your disk space** – Old downloaded miner and binary versions used to pile up forever. Tari Universe now cleans out the outdated ones after each update, so it stops quietly eating your hard drive.

✨ WHAT'S FIXED

😴 **Mining stays stopped when you stop it** – If you manually paused mining and then your computer slept and woke up, mining would sneak back on without asking. Now Tari Universe remembers you turned it off and leaves it off — while still auto-resuming in the cases where you actually want it to.

🔑 **Easier wallet import** – Pasting or typing your seed words used to throw a confusing "not a defined natural language" error if they were on separate lines or comma-separated. Now we accept seed words however they come — spaces, new lines, tabs, or commas — and the confirmation checkmark updates the moment you paste.

💸 **First send just works** – On a fresh install, your very first transaction could fail with a missing-file error. We've made send setup bulletproof so that first payment goes through the first time.

🍎 **Correct CPU hashrate on Mac** – Mac users, your CPU (RandomX) hashrate was showing the wrong units. It now displays the real numbers in the right units (H/s, kH/s, and so on), matching what your mining actually does.

🪟 **Windows stability round-up** – A bunch of Windows-specific gremlins squashed:
• Far fewer random crashes for NVIDIA GPU users — we fixed a driver library that was being loaded and unloaded every few seconds.
• Auto-start on boot now works even when Tari Universe is installed to a folder with spaces in the path (like "Program Files"), and existing installs fix themselves on next launch.
• Turning off "start on startup" now fully removes the scheduled task instead of leaving a piece of it behind.
• Leftover miner processes are cleaned up more reliably, even when the process name casing doesn't match.

🛡️ **Safer startup & shutdown** – Tari Universe is now much more careful when cleaning up a previous instance, so it won't accidentally shut down an unrelated program on your machine or crash while trying.

📊 **Honest node status** – Your node could show "Synced" from stale data even when it had actually stalled. Node status is now reported accurately, so what you see reflects what's really happening.

🔌 **No wasted requests for solo miners** – If you mine solo with pools turned off, the app was still pinging pool servers in the background. It now only checks pool stats when pool mining is actually enabled.

🔧 **Under the hood** – Updated to Tari core v5.4.0 (which also restores macOS node/wallet support), bumped the bundled miners (XMRig 6.26.0, lolMiner 1.98a), patched several security advisories, hardened our build against supply-chain attacks, and fixed macOS app notarization so future Mac releases keep flowing smoothly.

Thank you for all the reports that make releases like this possible. Keep 'em coming! 💜🐢

---

🚀 TARI UNIVERSE v1.6.11: Soonsville Sunrise

_February 26, 2026_

Hey Tari fam,

New release with stability improvements and a handful of bug fixes to keep things running smoothly.

✨ WHAT'S NEW & FIXED

- 🔧 **Better process management** – Tari Universe now wraps spawned child processes more reliably. Fewer orphan processes hanging around after the app shuts down.
- 🤖 **MCP server support** – Agents can now interact with Tari Universe through a Model Context Protocol (MCP) server. Let AI-powered tools plug directly into your mining setup.
- 🌐 **System language toggle fix** – The "Use System Language" toggle in Settings now works as expected. Previously it could get stuck or fail to apply your system's language correctly.
- 🐛 **Bug fixes** – Squashed a few bugs around the exit feedback survey, mining restart behavior when changing settings, and other small quirks.
- 🧹 **Under the hood** – Cleaned up Rust dependencies and updated to the latest Rust edition for better build performance and maintainability.

Thank you for your continued support! 💜🐢

---

🚀 TARI UNIVERSE v1.6.10: Master Oogway's Secret pt 2

_February 10, 2026_

Hey Tari fam,

Following up on last month's stability-focused release, Master Oogway's Secret pt 2 brings some important under-the-hood upgrades and a handy new feature for managing your node data.

✨ WHAT'S NEW & FIXED

- 📂 **Custom node data location** – You can now choose where your local node stores its chain data! Head to Settings to pick a custom directory, and Tari Universe will copy or move your existing chain data to the new location. Perfect if you want to free up space on your main drive or move things to a faster SSD.
- ⛏️ **XMRig updated to v6.25.0** – We've updated the CPU mining engine to the latest version for improved performance and stability. Heads up: you may need to update your antivirus exclusions, as the new binary can trigger a fresh false-positive detection.
- 🔒 **Tor updated to v15.0.5** – Updated to the latest Tor release for improved privacy and connection reliability.
- 🚫 **SHA-3 mining removed** – SHA-3 mining has been fully removed from Tari Universe. GPU mining is currently not supported on macOS. We're focusing our efforts on delivering the best possible CPU and merge-mining experience for now.
- 🧪 **Under the hood** – We've been hammering away on automated testing across both the frontend and backend to continue ensuring quality, stable releases over time.

Thank you for your patience and continued support. Tari Universe keeps getting better because of you! 💜🐢

---

🚀 TARI UNIVERSE v1.6.9: Master Oogway's Secret pt 1

_January 21, 2026_

✨ WHAT'S FIXED

- 🌉 **No more crashes when switching to Bridge** – Some of you experienced crashes when quickly switching between the Bridge and the main mining view. That's fixed! You can now toggle back and forth as fast as you want without the app crashing on you.
- 🌐 **Faster remote node experience** – If you're running in remote node mode, Tari Universe now communicates more efficiently with those nodes. We've switched to a smarter caching approach that means less waiting and more mining.
- 🔧 **Under the hood** – We've updated to the latest Tari core components (v5.2.1), bringing you the most recent stability improvements and bug fixes from the core team. Plus, we've cleaned up internal wallet code and refreshed dependencies across the app.

This one's all about making Tari Universe more solid and responsive. Thank you for your patience and your feedback—it helps us squash these bugs faster! 💜🐢

---

🚀 TARI UNIVERSE v1.6.8: The Bountiful Harvest Part 2

_December 16, 2025_

Hey Tari fam,

Quick bug fix release to smooth out a couple of rough edges from the last update.

✨ WHAT'S FIXED

- 🎁 **Airdrop claiming, streamlined** – We've refined the airdrop flow to make claiming your rewards clearer and more intuitive.
- 🕰️ **Wallet scanning back up to speed** – Fixed a bug that was slowing down wallet scanning. Your balance and transactions should now refresh much faster.

Thank you for your patience and all the helpful bug reports! 💜🐢

---

🚀 TARI UNIVERSE v1.6.7: The Bountiful Harvest

_December 2, 2025_

Hey Tari fam,

The big news: airdrop claiming is here! We've also fixed pause on battery mode for laptop users, improved the bridge, and made it easier to troubleshoot issues when they arise.

✨ WHAT'S NEW & FIXED

- 🎁 **Airdrop claiming** – The moment you've been waiting for! You can now claim your airdrop rewards directly in Tari Universe every month starting today! Click on the parachute icon to log in. The claiming interface walks you through the process with clear status updates and countdown timers for each installment. For Linux users, we created a step-by-step guide to [claiming on a Windows VM here](https://airdrop.tari.com/linux-faq).
- 🔋 **Pause on battery mode** – Laptop users, we prematurely announced this in the last update but it wasn't quite ready. Tari Universe now automatically pauses mining when you switch from wall power to battery, so you won't drain your laptop battery. A helpful dialog explains what's happening, and mining resumes automatically when you plug back in. (Turn off in Settings if you prefer)
- ⚙️ **Settings access during errors** – When something goes wrong and you see a critical error, you can now still access Settings. This means you can check your seed words or adjust settings even when the app hits a snag.
- 📋 **Transaction details, simplified** – No more triple-clicking to reveal hidden fields! All transaction details are now visible immediately with a scrollbar for longer content.
- 🎛️ **Mode selector fix** – Fixed the annoying bug where switching from Custom mode required selecting your new mode twice.

---

🚀 TARI UNIVERSE v1.6.6: Seasons of Soon

_November 11, 2025_

Hey Tari fam,

This release makes mining Tari more convenient than ever before! We've also fixed hashrate display issues, improved wallet balance updates, and improved handling of config files and error messages.

✨ WHAT'S NEW & FIXED

- 🔋 **Pause on battery mode** – Laptop users, this one's for you! Tari Universe now automatically pauses mining when you switch from being plugged in to battery, so you won't drain your laptop battery. As soon as you plug back in, mining resumes right where you left off. (Turn off in Settings)
- ⏰ **Schedule your mining** – Take complete control of when Tari Universe mines. Set a custom schedule (and mode!) e.g., every night ludicrous from 9 PM to 6 AM. Mine during off-peak hours or when you're not using your computer.
- 🪟 **System tray improvements** – You now have full control over how Tari Universe behaves when you close it. Choose to minimize to the system tray instead of fully exiting, keep mining in the background, and get a clear dialog explaining your options. On Windows, the taskbar icon now behaves like other tray apps for a cleaner experience.
- 📊 **Accurate hashrate display** – Your CPU mining hashrate was showing inflated numbers because we were accidentally adding rather than averaging. Now you'll see the real hashrate that matches what mining pools report.
- 💰 **Wallet balance updates instantly** – We've heard from many of you that available balance would get stuck at zero after sending transactions, sometimes for 40+ minutes.
- 🔐 **Better PIN error feedback** – When you enter an incorrect PIN during the "Sync with Phone" flow, you'll now see a clear error message instead of wondering what went wrong.

---

🚀 TARI UNIVERSE v1.6.5: The Invisible Garden - Part 3

_October 23, 2025_

Hey Tari fam,

The big news: you can now pause mining for 2 hours, 8 hours, or until you manually restart. Plus we've made system tray more informative and fixed a bunch of setup issues.

✨ WHAT'S NEW & FIXED

- **Pause mining** – Need a break? Pause mining for 2 hours, 8 hours, or until manual restart. Mining auto-resumes when the time's up.
- **Better system tray** – Share count now displays in the menu so you can track your progress without opening the app. The Tari icon now appears in your main taskbar for quick access.
- **Smarter mining fallbacks** – If merge mining (solo) fails to start, the app automatically falls back to pool mining so you keep earning.
- **More reliable setup** – GPU mining phase no longer times out during downloads (increased to 15 minutes). Binary extraction now retries with exponential backoff if antivirus briefly locks files.
- **Tower animation fixes** – Fixed the issue where the tower animation would appear faded on startup when Visual Mode was disabled. Tower now properly displays and animates based on your settings.
- **Better stats** – Fixed Kryptex threshold formatting. Improved hashrate display with proper decimals across all ranges.
- **Under the hood** – Updated to Tari core v5.1.0, upgraded error tracking with new Sentry integration, updated dependencies, improved telemetry for better bug tracking.

---

🚀 TARI UNIVERSE v1.6.4: The Invisible Garden — Part 2

_October 20, 2025_

Hey Tari fam,

Quick hotfix! We've resolved the issue where pool rewards would stop updating in the app. If you thought you weren't earning, don't worry—you were! Your rewards were accumulating the whole time, they just weren't displaying properly.

Everything should now update smoothly. Thanks for your patience! 💜🐜

---
🚀 TARI UNIVERSE v1.6.3: The Invisible Garden

_October 13, 2025_

Hey everyone,

Following up on our previous update that made Universe less resource-intensive for lower-end laptops—resulting in a 30% increase in new miner retention—this release introduces a new low-power Eco mode and system tray experience that allows you to put mining in the background while you use your computer for other things! Plus we've packed in some thoughtful optimizations and polish that make everything smoother and smarter.

✨ WHAT'S NEW & FIXED

- **System tray mining control** – Clicking the close button now minimizes to system tray instead of shutting down. Control mining, check pool rewards, adjust settings, or fully exit, all from your taskbar. Open the app from the dock menu anytime.
- **Memory optimization** – CPU mining in Eco mode now uses XMRig's light mode, saving 2 GB of RAM.
- **Better stats display** – Kryptex pool stats now hide fields when data isn't available. Hashrate formatting improved with proper decimals for all ranges.
- **Reliability fixes** – Pool configuration updates work correctly again. Base node no longer advertises un-dialable TCP addresses. All mining processes properly terminate when shutting down.
- **Translation updates** – Updated all translations and added Brazilian Portuguese, bringing the total supported languages to 14! 🇧🇷

This release marks a major step forward in how you interact with Tari Universe throughout your day. Happy mining! 💜🐢

---

🚀 TARI UNIVERSE v1.6.2: The Luminous Threshold

_September 25, 2025_

Hey Tari fam,

This release is all about removing friction! We're making the first-time experience smoother for new users while fixing pain points that have been tripping up our veteran miners.

✨ WHAT'S FIXED

- **First-time experience** – GPU mining now automatically disables on systems with integrated graphics and less than 16 GB RAM to prevent performance issues. Advanced users can re-enable it in Settings if needed.
- **Pool options** – Added Kryptex to the list of available mining pools for more choice and flexibility.
- **GPU & antivirus** – Fixed pool switching issues and improved Windows Defender integration to prevent mining binaries from being flagged as false positives.
- **Wallet reliability** – Transaction history now loads properly after switching between local and remote nodes, plus better handling of long transaction descriptions and wallet resets.
- **Settings fixes** – Language dropdown now updates correctly when changed, exchange addresses save properly, and corrupted config files automatically recover.

---

🚀 TARI UNIVERSE v1.6.1: Hotfix — The Kingdom of All Waters Part 2

_September 18, 2025_

Hey Tari fam,

🐓 Following up on the workaround we shared before the hard fork at block 95,000: this hotfix resolves the C29 pool address bug. If you didn't manage to apply the workaround in time, no worries—LuckyPool temporarily redirected the SHA-3 pool to C29 so you didn't miss out. With this update, Tari Universe now automatically defaults to the correct C29 pool address.

✨ WHAT'S FIXED

- 🎯 **Correct C29 Pool Connection** – Tari Universe now automatically connects to the right Cuckaroo29 pool address without any manual setup needed.
- ⚡ **Faster GPU Switching** – When your GPU needs to switch miners, it now happens in 3 minutes instead of 30.
- 🔧 **Smarter GPU Management** – Better fallback logic means if one GPU miner isn't working, the app intelligently switches to the best alternative for your hardware.
- 🌐 **Pool Stats Fix** – Fixed the SHA-3x pool stats display so you can track your mining progress accurately.

---

🚀 TARI UNIVERSE v1.6.0: The Kingdom of All Waters

_September 15, 2025_

Hey Tari fam,

Introducing Tari Universe v1.6.0 "The Kingdom of All Waters." This release is a huge step forward for the Tari community: the Cuckaroo29 hard fork is nearly upon us! At block 95,000, Tari becomes the first blockchain with dedicated mining lanes for every type of mining hardware. No matter what you're running, there's a lane built for you.

This four-lane approach doesn't only make mining fairer, it makes the network incredibly secure by requiring attackers to control multiple mining hardware ecosystems simultaneously to successfully 51% attack the network.

🛣️ **Four Mining Lanes** – Every miner gets their own dedicated space:

- 🤝 **25% Tari RandomX merge-mining with Monero**
- ⚡ **25% Tari RandomX mining** for nearly any desktop or laptop hardware
- 🔧 **25% SHA-3x algorithm** for FPGA/ASIC miners (the "big" miners)
- 🎮 **NEW - 25% Cuckaroo29 (C29) algorithm** for ASIC-resistant GPU mining (for desktop GPU miners)

✨ WHAT'S NEW

- **C29 Support**: GPU mining defaults to C29 pool mining (LuckyPool) if your system can support it.

**Things to know:**

- C29 requires 7+ GB VRAM and measures performance in Graphs per second (G/s) rather than Hashes per second (H/s).
- It's memory-bound, so Tari Universe power levels won't have any effect (it's either on or off).
- Tari Universe automatically switches to SHA-3x pool mining for GPUs with less VRAM.
- Mac support for Cuckaroo29 mining coming in a future update

---

🚀 TARI UNIVERSE v1.5.17: Soon's Question

_September 9, 2025_

✨ WHAT'S NEW

- 📝 **Quick Exit Survey** – If you close the app, we'll ask a couple of quick questions to help us prioritize what to fix next.

---

🚀 TARI UNIVERSE v1.5.15: Hotfix — Tor Process Fix

_September 4, 2025_

🔄 Rolling out via auto-update

✨ WHAT'S FIXED

- 🔧 **Tor Process Cleanup** – Enhanced our cleanup routines to properly terminate Tor processes that were preventing local node updates and causing lingering version incompatibilities.

---

🚀 TARI UNIVERSE v1.5.14: The Season of Light — Part 8

_September 2, 2025_

✨ WHAT'S NEW

- 🔧 **Even Smarter Setup Process** – Completely redesigned setup with No Intro Screen and better error recovery. When things go wrong, you'll get clear options to restart individual components or send logs. The app can run with limited features if some modules fail (this was partially implemented in the previous release).
- ⚡ **New "Turbo" Mining Mode** – We've added a new 🌪️ Turbo mode between Eco and Ludicrous! Your old Eco setting (10%) is now Turbo, and the new Eco mode uses just 1% CPU for ultra-light mining by default. This eliminates an initial source of pain for users where Eco mode was too intense for lower-end machines.
- 🖥️ **Windows GPU Mining Fixes** – Enhanced support for tricky GPU setups with automatic driver detection, OpenCL package checking, and Windows Defender exclusions for mining files.
- 🌐 **Performance Boost** – Massive reduction in network calls to remote nodes (up to 99% fewer requests) for snappier performance and less server load.
- 🎨 **Polish & Fixes** – Better dark mode support, improved user avatars, fixed node switching issues. Note: We are aware of a UI issue with Remote + Local mode (falling back to Local when you are sync'd), which is that your sync progress is not displayed in the UI.
- 👉 **Base Node Update** – 5.0.0 fixes the recent spike in frag and prepares the network for Cuckaroo (C29), Along with many other under-the-hood improvements.

---

🚀 TARI UNIVERSE v1.5.12: The Season of Light — Part 7

_August 25, 2025_

✨ WHAT'S NEW

- 🚀 **Auto-update Fix** – We've completely redesigned how auto-updates work to eliminate the race condition that was causing the app to freeze right before restarting.
- ⚡ **Missing GPU crashes** – GPU miner files now only load when GPU detection is successful, preventing errors and improving startup reliability for all users. The app now gracefully handles systems without GPUs instead of crashing during startup.
- 💳 **Failed tx signing fix** – Fixed an issue where failed transaction signing on spend wallets would lock funds on view wallets. Now if signing fails, the transaction gets properly cancelled to prevent locked UTXOs.
- 🔧 **Wallet seed word fixes** – Seamless migration for wallet configurations when core address types change. Your existing wallet settings will automatically update to the new format without any action needed.
- 🌐 **Tor crashes** – Prevented unnecessary Tor startup on remote nodes, improving connection speed and reliability for users on remote configurations.
- ⬆️ **Core system upgrades** – Updated to Tari Core v5.0.0-pre.3 with improved stability and performance across all components.

---

🚀 TARI UNIVERSE v1.5.9: The Season of Light — Part 6½ Hotfix

_August 14, 2025_

Hey Tari OGs,

Quick hotfix coming your way! We've identified and fixed a GPU miner disconnection issue that was interrupting mining. Your GPUs should now stay connected and keep earning consistently.

---

🚀 TARI UNIVERSE v1.5.7: The Season of Light — Part 6

_August 12, 2025_

Hey everyone,

Introducing "Season of Light" Part 6 (we are getting to the end of this series.. we promise!). The goal for the Season of Light series is to make Tari Universe "just work" for as many users as possible. We've made a lot of progress with this release, thanks to all of the help and support of the Tari community. There's still more to do (we think Season of Light is Harry Potter film series in length…).

✨ WHAT'S NEW

- 🔄 **Improved pool mining** – RXT and SHA-3 mining now run on LuckyPool by default, with built-in support for multiple pools. You can choose your preferred pool via a new dropdown selector (all stratum pools are compatible; stats endpoints currently available for SupportXTM and LuckyPool).
    - Note: Your previous Hatchling rewards above 1 XTM will be paid out this week.
- 💪 **Smarter error handling** – If a mining component runs into issues, the app will now automatically disable that component (local/GPU/CPU mining) and keep everything else running smoothly. Additional fallback systems are on the way.
- 🔔 **Streamlined security prompts** – Security notifications now appear in a less intrusive way without all the popups, so your mining flow stays uninterrupted.
- 🎬 **Animation improvements** – Win animations now handle block height changes without getting stuck.

---

🚀 TARI UNIVERSE v1.5.4: The Season of Light: Part 5

_August 1, 2025_

Hey everyone,

Introducing "Season of Light" Part 5: a follow-up release to Wednesday's huge update. We've been listening to your feedback and squashing bugs FAST. That's not all! Season of Light Part 5 includes a NEW seamless Gate.io integration that automatically converts your XTM to wXTM right into your exchange account.

✨ WHAT'S NEW

- 🏦 Mine directly to your Gate account – You can now enter your Gate ETH mining address and have your XTM automatically wrapped to ETH and deposited directly into your exchange account! Your XTM gets wrapped once you reach the 8 XTM threshold (The bridge will start processing these transactions on Monday, every 6 hours)
- 🖥️ Improved GPU mining reliability – No more frustrating OpenCL library errors that prevented your GPU from mining! We've fixed compatibility issues and enhanced GPU detection, so your graphics card gets recognized.
- 💰 Wallet balance accuracy after imports – Fixed an issue where your wallet balance would show incorrectly for up to 30 seconds after importing or refreshing. Your balance now updates every 5 seconds for the first 2 minutes, ensuring you always see accurate amounts immediately.
- ↩️ Fixed send transaction workflow – No more getting stuck! We've fixed the issue where the "Review" button would become disabled if you went back to edit your send transaction details. You can now freely navigate between screens without losing your progress.
- 🌉 Bridge screen improvements – Removed distracting banner notifications that were covering important content when bridging funds.
- 💬 Enhanced transaction messages – You can now send transactions with empty messages without encountering errors. Sometimes you just want to send funds without adding a note.
- 📱 Fixed phone sync dialog – Resolved an issue where the sync-to-phone feature would cover the PIN entry dialog, preventing you from completing the sync process.
- ✨ Smoother wallet navigation – No more jarring blur effects when browsing your transaction history.

---

🚀 TARI UNIVERSE v1.5.3: The Season of Light: Part 4

_July 30, 2025_

🔄 Rolling out via auto-update

Hey everyone,

Picture this: you download Tari Universe, and within a minute or two, you're earning XTM on both CPU AND GPU! No more waiting hours for sync, and no setup failures. Just pure, near-instant mining rewards!

✨ WHAT'S NEW

- ⚡ Near-instant GPU (SHA3) Mining – Instead of waiting for many minutes or hours to sync, your GPU will now mine to a community-supported pool FAST (nearly instantly!)
    - You can toggle between Remote + Local (the default if you are upgrading), Remote only (default for new installs), or Local only
    - You can disable pool mining which will fall back to solo mining (merge-mined RX, and SHA3)
- 🔧 Better GPU Miner – We've integrated a new community-supported GPU miner that's ~15% more efficient than before
- 💳 Faster Wallet Sync – Say goodbye to waiting hours! Since you don't have to wait for local node sync, your wallet transactions will show up faster (and your balance instantly)
- 🔐 Enhanced Security – Major upgrades to seed word handling to keep your XTM even safer
- 🛜 Massive Bandwidth Savings – Tari Universe will now use ~80% less bandwidth by default. This is a HUGE deal and one of our most requested improvements!
- 💾 Massive Disk Storage Savings – By default, Tari Universe will consume a lot less disk storage

---

🔥 HOTFIX v1.2.17: XMRig extraction bug on windows

_July 10, 2025_

Hey everyone,

We've received reports of a setup issue affecting some Windows machines, where XMRig initialization fails with the error "Failed to download xmrig: the file exists." XMRig is the component that enables your CPU to mine Tari using RandomX, so it's very important

This problem is an unexpected side effect of the improvements we shipped in yesterday's v1.2.16 release. It only affects the scenario where XMRig was unable to be fully updated on the first attempt. Contributors have identified the root cause and prepared a hotfix that should resolve the file extraction issue.

---

🚀 TARI UNIVERSE v1.2.16: The Season of Light: Part 3

_July 9, 2025_

Hey everyone,

Welcome everyone, to Tari Universe v1.2.16 aka "The Season of Light: Part 3!" This release of Tari Universe is a game-changer. It's filled to the brim with a ton of under-the-hood upgrades, tweaks, and improvements. It also introduces a brand new, groundbreaking feature: block bubbles!

Block bubbles are an entirely new way to experience Tari blocks. Every block is represented by a bubble in the Tari Universe (and Tari.com!) interface, including the XTM reward amount and the time it takes Tari miners to find the solution. When a block is solved, a lovely animation is played before the next block enters the Universe. It's fun, beautiful, and provides valuable information on what's happening with the Tari network block by block!

Let us know what you think about block bubbles. We hope you love them as much as Tari contributors do!

✨ WHAT'S NEW

- 🫧 **Block Bubbles** – A fun, beautiful, and invaluable real-time visualization of block production and XTM rewards
- 🎨 **Interface Polish** – We've moved the Send and Receive buttons to the filter row for a cleaner wallet layout. The Exchange button now smartly hides when you scroll through your transaction history, and your balance display shows "My Balance" when available. The Start Mining button now has better visual feedback between active and inactive states
- 🌉 **Transaction Organization** – Bridge transactions are no longer mixed up with mining Rewards. They now only show up in "Transactions" and "All Activity"
- 🔧 **System Reliability** – Improved file downloads that can now resume if interrupted, better Tor stability on Linux by using bundled libraries, better log file uploads, detailed database migration progress tracking, and fixed seed word restoration issues
- ⚙️ **Performance Updates** – Updated XMRig to version 6.24.0, fixed app unlock timing issues, and improved app restart handling
- 🏗️ **Under the Hood** – Enhanced network connectivity checking, better error handling for corrupted downloads, and improved request client architecture for more reliable operations

---

🚀 TARI UNIVERSE v1.2.15: The Season of Light: Part 2

_July 2, 2025_

Hey everyone,

Tari contributors are excited to unveil Tari Universe v1.2.15 "The Season of Light Part 2." This release builds on the success of the first Season of Light release last week, which meaningfully improved both the conversion rate for new users and overall retention rate by over 20%. This release features significant changes to the UI for Tari Universe to better communicate when you should expect your first rewards, and how long it will take to see your wallet balance. It also has more under the hood updates to improve overall sync ability and reduce the potential for errors. We can't wait to hear what you think about Season of Light Part 2!

✨ WHAT'S NEW

- ⏰ **Clear Timing** – We now tell you how long to expect for three key milestones:
    - A. CPU rewards
    - B. GPU mining activation
    - C. wallet balance updates
- 🎉 **Victory Celebrations** – Many miners are winning but had no idea! We've completely revamped the winning experience to make your victories more fun and enjoyable
- 🎛️ **Streamlined Controls** – The Start, Stop, and Power Level buttons have been polished and refined for a smoother, more intuitive mining experience
- 🔧 **Under-the-Hood Improvements** – Various bug fixes and optimizations to further improve the stability of Tari Universe, and reduce the potential for errors

---

🚀 TARI UNIVERSE v1.2.14: The Season of Light

_June 27, 2025_

Hey everyone,

Tari contributors are proud to introduce Tari Universe v1.2.14, the first release in the "The Season of Light" series. "The Season of Light" releases are focused on one goal: make Tari Universe work well on as many computers as possible. Our first release in this series makes significant headway on this front by eliminating several root causes for the dreaded "node setup failure" timeout and sync challenges. We can't wait to hear your thoughts on the first Season of Light release!

✨ WHAT'S NEW

- 🔄 **Sync Reliability** – The setup process sometimes prematurely gives up ("node setup failed" error) on slower connections, whereas now it will continue if it detects that progress is still being made
- ⚡ **Installing Dependencies** – Previously, set-up failures sometimes occurred if too many miners attempted to update all at once, such as during an automatic update. We also fixed a bug that was impacting the downloading of Tor
- 🌉 **Bridge Timeouts** – We've fixed the issue where Tari Universe was overwhelming the bridge with excessive requests, causing timeouts
- 🔑 **Seed Word Import** – We've fixed the issue where seed word imports were failing for some users
- ⚙️ **Your Power Settings Stay Put** – As many of you reported, switching between Eco, Ludicrous, and Custom mining modes would reset your carefully chosen power level settings. Your preferences now stick
- 🖥️ **Port Settings** - For more technical users who want to see how things work under the hood, we've exposed the gRPC port numbers in Settings

---

🚀 TARI UNIVERSE v1.2.12: The Bloom Beyond

_June 18, 2025_

Hey everyone,

Welcome to "The Bloom Beyond" release of Tari Universe. This release adds some finishing touches to yesterday's CEXy Mining-focused release. We hope you are all enjoying lots of CEXy Mining out there in the Tari Universe!

✨ WHAT'S NEW

- 💰 Mining Rewards Display – Mining Rewards in progress no longer flicker between address balances when you change your wallet address. Pool tooltips show up when you hover over them.
- ⚙️ Exchange Settings – Your exchange preferences are saved properly and won't reset when you restart the app.
- 💼 Wallet Interface – We've heard from many of you that the wallet felt clunky and hard to navigate. We've streamlined the interface so you can find what you need faster.
- 🌍 Bridge Languages – The bridge now works in 12 languages, like the rest of Tari Universe, so you can use Tari Universe in your native language!
- 🔧 Core Updates – No more losing track of your payment references! We've fixed an issue where your payment reference information would disappear during blockchain syncs

🐞 KNOWN ISSUES

- We know some of you are still experiencing setup and chain sync failures. Contributors are working on fixes coming soon.
- The Tari bridge sometimes becomes unresponsive. A fix is in the works.

---

🚀 TARI UNIVERSE v1.2.10: The Eternal Bloom

_June 17, 2025_

Hey everyone,

Tari contributors have been working behind the scenes with Centralized Exchanges (CEXs) on a breakthrough new type of collaboration 💪🚀

Today, when CEXs list a project, there is a standard playbook involving trading competitions, AMAs etc. These elements are a great way for active CEX users to learn about new projects. What about legacy CEX users? Users that haven't logged in or traded in a while? How can we collaborate with CEXs to engage them?

A plucky group of Tari contributors started thinking about this challenge and came up with a novel idea: what if you could enter a deposit wallet address from a supported exchange in Tari Universe, and mine directly to the CEX?

This way, ALL users from the exchange (active and legacy alike!) can generate new liquidity for themselves on the CEX without needing to deposit fiat. And the Tari network gains tons of new miners in the process. We call this idea: CEXy Mining (blame @fluffypony for the name :P), and it's live in Tari Universe v1.2.10 aka "The Eternal Bloom!"

We're very lucky to have the support of forward thinking exchanges such as CoinEx, XT, and Biconomy. They are all launching support for CEXy Mining today!

Imagine if every exchange that chooses to list Tari becomes a part of the CEXy Mining program. Tens of millions of users (and perhaps hundreds of millions in future) will discover Tari, and many will start mining with Tari Universe!

PS: XT, Biconomy, and CoinEx are offering bonus XTM if you choose to use the CEXy Mining feature with them! The bonus program will occur in seasons, and today is the beginning of Season 1 🥳

✨ How CEXy Mining Works

1. 💜🐢 Install Tari Universe

2. 🤝 Connect Tari Universe to your desired CEX - Enter your Tari deposit address from your chosen exchange (Biconomy, XT, or CoinEx)

3. 💎 Mine XTM and Earn Bonuses! – Start mining with Tari Universe! When you reach the bonus threshold for your chosen exchange, they'll reward you with bonus XTM 🙌

🐞 Known Issues (Fixes Coming Soon)

• If you switch back to your Tari Universe address after mining to an exchange, your Rewards in Progress may alternate between your Universe address and your Exchange address until you restart the application.

---

🚀 TARI UNIVERSE v1.2.9: Colonies of Light

_June 12, 2025_

Hey everyone,

Tari contributors continue to pull out all the stops to make Tari Universe the most beautiful and easiest-to-use crypto app in the world. Introducing the "Colonies of Light" release of Tari Universe, an awesome release filled to the brim with tweaks, bug fixes, and amazing updates

✨ What's New in "Colonies of Light"

- 🔗 **Link to Supported Exchanges**: We've introduced a new interface that makes it easy to see the list of CEXs that have listed XTM, and directly access them
- 💎 **Revamped Transaction History**: We've completely revamped the Tari Universe transaction history (!!!). Now your TX history will include your bridge transactions and better formatting. It's clean, clear, and far easier to use than ever before
- 🛡️ **Linux Tor Support**: We know the Tari Linux community will be hyped about this one: we've added missing library support for much smoother Linux installs
- ⏱️ **Smarter Download Handling**: Many of you have reported "node setup failure" errors when running Tari Universe. Our new download handling system should make these errors a thing of the past in MOST cases (not all.. but we're getting closer!). We can't wait to hear how this new system works for you
- ⚡ **Stability and Reliability Improvements**: For Tari Universe users on lower-end machines, Tari Universe should now be faster and more responsive for you
- 🔄 **Airdrop Game**: We fixed a bug where the Start/Stop mining button was getting stuck when logged into the Tari Airdrop Game

---

🚀 TARI UNIVERSE v1.2.8: The Feast of Light

_June 9, 2025_

🔄 Rolling out via auto-update

Hey everyone,

Introducing Tari Universe v1.2.8 "The Feast of Light." This release of Tari Universe adds an awesome new feature to the mix: now you can buy wXTM natively in Tari Universe with ETH, USDT, or USDC (!!!)

✨ What's New in "The Feast of Light"

- 🌌 **Buy wXTM natively in Tari Universe**: Purchase wXTM directly using ETH, USDT, or USDC within the application
- 🔄 **Bridge Status View**: We've significantly improved status updates throughout the bridging journey

---

🚀 TARI UNIVERSE v1.2.7: The Crown of Every Heart

_June 5, 2025_

Hey everyone,

🎉 Tari Mainnet is nearly a month old! Tari Universe v1.2.7, also known as "The Crown of Every Heart," focuses on making the world's easiest-to-use crypto app smoother, faster, and more consistent. Our goal is for Tari Universe to become a "set it and forget" type of application. A well-oiled machine. With the release of "The Crown of Every Heart, we take a significant step together towards this goal!

✨ What's New

- 🔡 **Improved message rendering**: Fixed garbled character issues when displaying messages from exchanges and third-party sources.
- 🛡️ **Enhanced transaction error handling**: Clearer error messages for failed transactions and significantly reduced false "pending sends".
- ⚡ **Faster balance updates**: Wallet balances now update in near real-time to reflect on-chain states.
- 🔍 **Clearer transaction status display**: Transactions now clearly indicate whether they're pending, mined, confirmed, or completed—no more confusion around "Completed" meaning "still in mempool".

---

🚀 TARI UNIVERSE v1.2.6: The Second Song of Soon

_June 3, 2025_

Hey everyone,

This is the hotfix you've been looking for. Introducing the "Second Song of Soon." The first song was an "acquired taste" as folks in the music business would call it, but this song is a hit. This release should fix the network sync challenges many of you have been facing, including the dreaded "stuck at 3 of 5", mining orphan blocks, and wallet sync issues.

Note: Tari Universe will display the “3 / 5 Starting Minotari node” message for ~30 minutes the first time while it re-syncs the chain. Don’t worry, you will be CPU mining on Hatchling pool in the meantime!

---

🚀 TARI UNIVERSE v1.2.2: The Song of Soon

_June 2, 2025_

Hey everyone,

As we approach week 4 of mainnet, Tari contributors are excited to share a new release of Tari Universe: v1.2.2, aka "The Song of Soon." This release focuses on maintenance, bug fixes, and enhancing the quality of life for all Tari Universe users. Thank you for your continuous feedback. Our goal is to make Tari Universe the world's best and easiest-to-use crypto app.

✨What's New: Desktop
• New animations to celebrate your pool wins
• UI cleanup and front-end performance improvements (removing bloat)
• GPU mining no longer requires a manual restart after loading
• Mac OS Keychain no longer prompts unnecessarily
• Fixed front-end memory leak
• Added translations (more coming)
• Fix for buttons requiring double clicks to toggle
• White screen (of death) fix on linux 🙌
• Base node update (low-level enhancements will reduce memory usage)

🐞 Known Issues (Fixes Coming Soon):
• 📱 Mobile Wallet – Some users are experiencing sync issues, disappearing transactions, and problems with exchange payment IDs
• 🌉 wXTM Bridge – Known issues include transactions stuck on pending, unclear failure states, and slow performance
• 🔗 Network Sync – Users may get stuck at "Setting up Tari Node 3/5" or see incorrect block heights
• ⚖️ Wallet Balance – Balance sync and transaction state feedback are being overhauled for accuracy and reliability

---

🚀 TARI UNIVERSE v1.2.0: The Flourishing

_May 28, 2025_

Hey everyone,

Welcome to Tari Universe v1.2.0 - "The Flourishing"! Contributors are thrilled to deliver powerful new features designed to expand the Tari Universe and create new opportunities for the Tari community:

🌉 New Features:
• Bridge XTM → wXTM NOW directly on Ethereum Mainnet via Metamask.
• Swap Ethereum & ETH tokens → wXTM COMING SOON natively within the Tari Universe.

These features mark an exciting step towards integrating Tari with broader blockchain ecosystems.

⚠️ Important Notes:
• MVP Release: Currently a one-way bridge (XTM → wXTM only). The two-way bridge (wXTM → XTM) is scheduled for release around July 2025.
• Transaction Cap: Transactions are initially capped at 100,000 XTM for security purposes. Transactions exceeding this amount will fail. There is no limit to the number of transactions you can do. This cap will increase and eventually be removed as the feature matures.
• Potential Bugs: Extensive QA testing has been conducted, but given the variety of community system configurations, you might encounter unforeseen issues. Please report bugs you encounter here: https://forms.gle/n8MVwLRrL9m6G7w39 so contributors can help!

🔖 Official wXTM Contract Address:
• Contract Address: `0xfD36fA88bb3feA8D1264fc89d70723b6a2B56958`
• Controller: `0x6c6f5B091bc50a6cB62e55B5c1EB7455205d2880`
• Bridge: `0xb72FD42A94a360587dCe790947e18A2CbcD4BC65`

A community-led liquidity pool has been seeded on Uniswap, but you are free to use your wXTM tokens with any Ethereum-compatible tool you prefer. Future deployments of wXTM across multiple chains will leverage LayerZero OFTs, enabling seamless cross-chain transfers.

🔍 Smart Contract Audit Report:
We want to thank the team at Coinspect for auditing the wXTM smart contract. You can view their audit report here: https://www.coinspect.com/doc/Coinspect%20-%20Smart%20Contract%20Audit%20-%20Tari%20-%20wXTM%20Bridge%20-%20Fix%20Review%20-%20v250528.pdf

🐞 Known Issues (Fixes Coming Soon):
• Metamask on iOS + Mac OSX combination for Tari Universe Swap: This combination of products doesn't work properly yet. It does work with other iOS based Ethereum wallets
• GPU Mining: Might require manual restart after sync completion
• Mac OS Keychain Prompts: Multiple prompts may appear during wallet updates. Choosing "Always Allow" resolves this issue
• Translations: Bridge feature translations are currently missing but will be added ASAP
• Display/UI Artifacts: Minor visual design errors present

---

🚀 TARI UNIVERSE v1.1.1 (HARD FORK): The Flow Supreme

_May 26, 2025_

Hey everyone!
Welcome to Tari Mainnet Week 3! Today, we're thrilled to launch "The Flow Supreme", an essential upgrade designed to supercharge mining rewards across a diverse range of hardware.

What's New?

✅ Network Hard Fork Complete
The Tari network has successfully forked as of block 15,000. Here's how the hash is now distributed:

- 33% RandomX (Merged mining with XMR)
- 33% RandomX (Solo mining for Tari)
- 33% SHA3

This means ~240 new blocks per day—an entirely fresh lane for miners to win Tari rewards!

✅ Tari Universe, now with "Hatchling" pool baked in

We've integrated a centralized, low-fee (1% for infra costs) mining (Hatchling!) pool specifically optimized for the Tari RandomX solo mining lane. This new pool ensures a steadier, more predictable flow of rewards for CPU miners with diverse hardware configurations, all while we continue refining the decentralized p2pool experience.

- Optional: You can still choose solo mining if that's your preference!
- CPU only: GPU miners will keep hashing directly via the native Tari p2pool.

⚠️ Known Issues (to be addressed in upcoming hotfix)

- GPU Mining: GPU mining may not start automatically. If this happens, you'll need to stop and then start mining for it to work _after_ sync completes
- Mac OS Keychain Prompts: On Mac, you'll be asked for your Keychain password many times when Universe updates the wallet. Selecting Always Allow will solve this issue

Expect a hot fix soon that solves both of them.

Thank you for being here and believing in Tari. You are Tari. We are ALL Tari 💜🐢

---

🚀 TARI UNIVERSE v1.0.12: The Shell Eternal

_May 26, 2025_

Hey everyone,
In preparation for the hard fork at block 15,000 today, contributors have prepared one more hotfix: "The Shell Eternal." Please update Tari Universe to this new version ASAP to help prepare the network for the hard fork. Thank you for being Tari OGs! 💜🐢

---

🚀 TARI UNIVERSE v1.0.11: The Shell Ascendant

_May 25, 2025_

Hey everyone,
Welcome to Day 19 of Tari mainnet! The "Shell Ascendant" hotfix prepares the network for the hard fork at block 15,000, happening ~ mid-late afternoon on Monday 26th UTC. A reminder of how the Tari network is changing:

Currently, the Tari network hash rate is split as follows:

- 50% RandomX (merge mine with XMR)
- 50% SHA3

After the hard fork, the network hash rate will be split as follows:

- 33% RandomX (merge with XMR)
- 33% RandomX (Tari solo mine)
- 33% SHA3

The goal is to create a new opportunity for Tari-focused miners to earn more rewards. All miners must upgrade their mining client to continue mining after the hard fork. If you don't, you'll be mining air 😛

---

🚀 TARI UNIVERSE v1.0.10: Waves of Resolve

_May 15, 2025_

Hey everyone,
Happy day 9 of Tari mainnet! The “Waves of Resolve” hotfix improves p2pool stability and networking reliability. P2pool ftw! 💜🐢

✨ WHAT’S NEW

- Reduces unnecessary resyncs to the p2pool share chain
- Fixes a bug where large messages in p2pool sent over the network were getting cut off because they were too big, which negatively impacted synching to the tip of the p2pool share chain

---

🚀 TARI UNIVERSE v1.0.0: A Boundless Paradise

_May 6, 2025_

Hey Everyone,

The day is finally here. After 2,863 days of hard work (!!!), the Tari mainnet is LIVE. Thank you for believing in us. For your passion. Late night bug reports. And brilliant ideas for making Tari Universe even better. Tari exists because of you 💜🐢
The birth of a proof-of-work network is special. In the early days, the network needs time to stabilize and find its rhythm. We call this the “warm-up phase.”

Contributors and early supporters of the Tari network (like exchanges and infrastructure partners) expect the warm-up phase to last about 15 days. After that, the network will transition to a more stable state.
During the warm-up phase, some quirks are normal. You might see block time fluctuations, temporary disconnections, syncing delays, or even short-lived forks that require your node to reconnect to the main chain.
The warm-up phase is a great time to mine because rewards are highest per block. We hope the early days of the Tari network are rewarding for you.

Let the games begin. May the blocks be forever in your favor!
