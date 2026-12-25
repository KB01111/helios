# Releasing Helios

Helios has two packages built from one source and three separate steps: CI, previews and stable promotion. No
step publishes a stable release by itself. The [local daily-driver assessment](daily-driver-sign-off.md) records
the outstanding checks for the working tree. Always generate a new acceptance matrix for the candidate SHA.

## Channels

| Package | Channel | Who installs it | Needs |
|---|---|---|---|
| `Helios-Desktop-<v>-x64.msix` | **Desktop**, the only package that becomes stable | Anyone on Windows 11 x64 | Nothing: a standard user with Developer Mode off |
| `Helios-Launcher-<v>-x64.msix` | **Xbox**, preview only | Xbox mode (gaming home) testers | Developer Mode and an elevated `Install-Helios.ps1` |

Both packages have the same identity (`KB01111.HeliosLauncher`), so either one upgrades the other in place. Both
carry the WinUI hub, Helios Desktop (GPUI), the taskbar guard and **Helios Recovery**: a Start entry plus the
`helios-recover` command. The Desktop package is the manifest with the Xbox-only declarations taken out by
`scripts/Set-PackageChannel.ps1`: the `Microsoft.appCategory.gamingHome` custom capability and the
`windows.gamingApp` extension. `CustomCapability.SCCD` is also left out. `scripts/Build-Package.ps1 -Channel
Desktop|Xbox` builds either one, and `scripts/Test-PackageContents.ps1` checks the result. CI builds and checks both.
Finish native builds before packaging. The build compares SHA-256 hashes of the packaged binaries, license,
Focus manifest and WASM with the local inputs before copying the MSIX to the requested output. Use
`-VerifyBuild` on the contents checker to repeat that comparison from the same checkout.

## 1. CI (`windows.yml`)

Runs on every push and pull request: the Rust, C# and cross-language suites, the script tests, the shell budgets,
the taskbar takeover harness, and both package builds. It publishes nothing. A step that cannot run on a hosted
runner reports **BLOCKED** as a warning, never a pass. Examples are the takeover harness without an Explorer
taskbar, and benchmarks without a GPU.

## 2. Previews (`release.yml`, automatic on master)

Every master push tags the next version and publishes a GitHub **prerelease** titled "Helios <v> (Preview)", with:

- both MSIX files
- `build-info.json`: the exact SHA, the signer and each package's SHA-256
- `Install-Helios.ps1`

A preview is never marked *latest* and carries **no update feed**, so installed stable copies do not follow it. If
`HELIOS_SIGNING_PFX` is not set, the preview is signed with a throwaway certificate and attaches
`Helios-Preview.cer`. Such a preview is for testing only and can never be promoted.

## 3. Stable (`promote-stable.yml`, run by a maintainer)

Run **Actions → Promote to stable → Run workflow** with the preview's tag (`v0.5.3`) and its full commit SHA. Steps 1
to 6 only check and build: a failure there publishes nothing. Step 7 changes the public release in stages, so it can
stop partway (see *Recovery after a failure in step 7* below):

1. The tag points at that SHA, the SHA is on master, the release is a published preview, and its `build-info.json`
   names the same SHA and version and a real (not throwaway) signer.
2. The latest completed *Windows build and tests* run on that exact SHA succeeded.
3. The preview has an `acceptance-matrix.json` for that exact SHA, and every gate in
   [`acceptance-gates.json`](acceptance-gates.json) is a PASS with the evidence it accepts (see below).
4. The signing identity:
   - `HELIOS_SIGNING_PFX` is set (never a throwaway certificate).
   - Its thumbprint is in `HELIOS_SIGNING_THUMBPRINTS`, and it is valid for at least another week.
   - Its subject equals the manifest `Publisher`.
   - The current stable release was signed by the same subject with a pinned thumbprint. A lookup that fails for any
     reason other than "there is no stable release yet" stops the promotion; it never skips this check. That means an HTTP 404
     **and** a readable release list with no published non-preview release in it.
5. It rebuilds the Desktop package from that SHA, signs and timestamps it, and runs `signtool verify /pa`. That
   check uses the runner's default trust and imports nothing, so a certificate that a standard user's PC would not
   trust fails here.
6. It writes `Helios-Desktop.appinstaller` and checks that it names this release's MSIX, version, identity and publisher.
7. Only then does it:
   - upload the stable files, removing the Xbox MSIX and any preview certificate from the release;
   - mark the release non-prerelease and **latest**;
   - fetch `releases/latest/download/Helios-Desktop.appinstaller` and confirm it serves the exact MSIX it signed.

### Recovery after a failure in step 7

Step 7 uploads and replaces assets on the public preview release, then removes the Xbox package and any preview
certificate, then marks the release stable and latest. If it stops between those actions, the release is **partly
changed but still a preview**: it may already carry the stable feed and MSIX next to the Xbox package. It is not
latest. The in-app Preview reader skips a release with a Stable App Installer feed or valid Stable-promotion metadata,
so a partially promoted tag is not distributed as Preview even before its prerelease flag changes. It also skips a tag
missing the requested package variant, but any malformed metadata or invalid selected asset still fails closed. Fix the cause (the job log names the failing call) and run **Promote to
stable** again with the same tag and SHA. That is safe because the preview check still passes, the uploads use
`--clobber`, and the removal of the Xbox package ignores one that is already gone. Do not hand-edit assets unless the
rerun keeps failing.

If the promotion finished and the last check (the feed check) fails (it retries for about five minutes), the
release is already stable and latest, so running the promotion again fails its preview check. To recover:

1. Open the release and confirm it carries `Helios-Desktop-<v>-x64.msix`, `Helios-Desktop.appinstaller` and
   `build-info.json`, and no Xbox MSIX or preview certificate.
2. Run **Promote to stable** again with the same tag and SHA and **verify_published** checked. That mode changes
   nothing: it checks that the release is the latest stable for that SHA, then repeats the feed check against the
   hash in its `build-info.json`.
3. If the feed still serves something else, withdraw this release:
   - there is a previous stable: mark it as latest again (`gh release edit <previous tag> --latest`), so installed
     copies keep following a verified feed;
   - **this was the first stable**: there is nothing to fall back to, so make the release a preview again
     (`gh release edit <tag> --prerelease --latest=false`). `releases/latest` then has no release and the feed URL
     stops resolving. Also delete its `Helios-Desktop.appinstaller` asset (`gh release delete-asset <tag>
     Helios-Desktop.appinstaller --yes`) so a later look at the release does not find an unverified feed. **Keep the
     Stable-promotion `build-info.json` marker** (`channel: Desktop`, `ci`, one Desktop package) intact: simply relabelling
     the tag is not permission to re-offer its rebuilt Stable MSIX as Preview. The in-app Preview reader rejects that
     valid promotion marker even when the feed and Xbox asset have been removed. To withdraw the package bytes too,
     remove the affected MSIX assets; never leave a withdrawn package paired with Preview-shaped metadata.

   Investigate before promoting again.

### One-time setup (maintainer)

- Secrets: `HELIOS_SIGNING_PFX` (base64 PFX) and `HELIOS_SIGNING_PASSWORD`. The certificate must chain to a root
  Windows trusts by default, such as Azure Trusted Signing or a commercial code-signing certificate. A self-signed
  certificate fails step 5 on purpose: users would need an administrator to trust it, so the package would not
  install as a standard user.
- Variable `HELIOS_SIGNING_THUMBPRINTS`: the comma-separated thumbprints stable may be signed with. When the
  certificate renews, add the new thumbprint *before* removing the old one. The subject must stay identical, or
  installed copies refuse the update.
- `Package.appxmanifest` `Publisher` must equal the certificate subject. Changing it changes the package identity,
  and existing installs will not upgrade.
- Environment `stable`: add required reviewers so a second person approves each promotion.

## Acceptance matrix

`scripts/Test-AcceptanceMatrix.ps1` checks a JSON file recorded for one SHA. The format is in the script's help.
For each gate, the file records:

- PASS, FAIL, BLOCKED or NOT RUN
- the environment: `ci`, `vm` or `hardware`, with its OS build, GPU and displays
- the steps that were run
- links to the artifacts
- for performance gates, the measured value

Targets come only from `acceptance-gates.json`. They are never copied into results, so measured numbers and
targets stay separate.

A gate missing from the matrix is NOT RUN. A PASS does not count if any of these hold:

- its environment kind is not evidence that gate accepts. For example, a CI benchmark is never a performance pass.
- it lacks steps or an artifact.
- it is a measured gate with no measured value.

To prepare a promotion:

1. Run the gates on disposable machines:
   - `Test-PackageLifecycle.ps1 -Disposable -Previous <last stable Desktop msix> -Current <this preview's Desktop
     msix>` on a **clean** machine without Helios. It installs and removes the packages itself, and stops (BLOCKED)
     when Helios is already installed. Both packages must have the same identity and signing *subject*; a renewed
     certificate with a new thumbprint is fine, because that is the update Windows accepts.
   - **First stable:** there is no last stable yet. Use as `-Previous` the Desktop MSIX of an earlier preview signed
     with the stable certificate (`build-info.json` shows `throwaway: false` and the pinned thumbprint). If there is
     none, publish one preview, then the candidate as a later preview, and qualify the candidate against the first.
   - On a second machine with the preview installed: `Test-TakeoverRecovery.ps1 -Disposable` and the manual gates,
     following their titles.
2. Merge the results into `acceptance-matrix.json` and run
   `./scripts/Test-AcceptanceMatrix.ps1 -Matrix acceptance-matrix.json -Sha <sha> -ForPromotion` locally.
3. Upload it with `gh release upload v<v> acceptance-matrix.json`.
4. Run the promotion.

## Install, upgrade and rollback

### In-app updates (Settings → About)

- **Check for updates** reads the official GitHub release metadata, not arbitrary package URLs. A registered stable feed
  remains Stable Desktop. For a standalone MSIX, its *exact installed version's* published tag determines the stream;
  a Desktop tag that has already been promoted is Stable; Xbox is always Preview, even if its Desktop counterpart was
  promoted. Unpublished/development builds and unknown feeds cannot update in app. A Preview check considers newer
  published prereleases among the 30 latest releases returned by GitHub and preserves the Desktop/Xbox variant. Partial
  promotion markers, valid withdrawn Stable metadata and missing requested variants are skipped; a malformed or untrusted
  selected candidate is not bypassed in favor of an older version. A standalone Desktop package does not embed an
  immutable release-stream marker, so a change to that tag's promotion status may change the *detected* stream on a
  subsequent check. The UI always labels the detected stream and requires an explicit Install click; it never installs
  automatically, downgrades, promotes a release, imports a certificate, or changes Developer Mode.
- A standalone MSIX (Stable or Preview) can be installed from the app only with a non-throwaway release signer matching
  the actual primary signer in the installed MSIX signature footprint. At Install click, Helios checks again (the offer cannot change silently),
  downloads the exact versioned MSIX, verifies the SHA-256 from `build-info.json`, manifest identity/publisher/version/
  architecture/variant, and the actual PKCS#7 signer using the same read-only locked local file handle. The lease
  denies writes/deletion/rename while Windows PackageManager opens the source and stages it; incompatible file sharing
  fails closed rather than unlocking and retrying. Windows performs final signature, chain and trust verification. If
  the release certificate changed or is throwaway, or if the installed signature footprint cannot be read/verified, use
  the official release instructions; the app distinguishes these reasons and does not import a certificate. A maintainer
  can configure the existing `HELIOS_SIGNING_PFX` and `HELIOS_SIGNING_PASSWORD` to sign successive previews with a
  durable certificate already trusted on the test PC.
  This is separate from stable promotion and does not qualify a Preview as stable.
- Stable checks validate the existing versioned `Helios-Desktop.appinstaller` against the exact release and its canonical
  stable URI, identity, version, x64 package and no-downgrade update policy. A directly installed Stable MSIX follows the
  same exact-byte installation policy as Preview, without enrolling in a feed. An existing Windows-registered Stable
  feed remains Windows-managed; the app displays the available update but does not bypass the association or pretend
  a mutable App Installer URL is the exact downloaded MSIX. Windows continues the launch/background feed policy.
- **Automatically check for updates** is opt-in. It checks at hub opening, at most once per 12-hour window even across
  hub restarts; it adds no always-on GPUI polling and never stages an update by itself. An automatic check is skipped
  before any networking if the timestamp cannot be persisted; a manually requested check can proceed with a visible
  warning. A reserved attempt consumes the automatic 12-hour window even on network failure (manual retry is always
  available). A backwards wall clock cannot trigger an extra automatic check. Stable's existing Windows-managed
  background feed policy is independent of this preference.
- **Install update** explicitly stages the verified offer with Windows PackageManager, with unsigned packages, forced
  shutdown and downgrades disabled and registration deferred while the package is in use. End any active tracked game
  session, return to Windows, turn off active desktop replacement/tiling and exit Helios Desktop/guard first, leaving the Settings hub open. The app checks
  again after downloading and never stops another process. Close and reopen Helios normally after Windows reports the
  result; the new installed version is the proof of successful registration. Closing the hub before staging cancels the
  download. No updater executable or downloaded script is run.

**Installed Windows acceptance (not implied by CI or the policy tests):** use a disposable Windows 11 standard-user
session with two sequential MSIX releases signed by the same trusted certificate. Check standalone Preview/Stable and
registered Stable Desktop discovery routes where available. Confirm that:

1. **Hard gate for direct in-app installation:** the installed package identity, as a standard user, can read its own
   `InstalledLocation/AppxSignature.p7x` and verify the actual primary signer. If the footprint is absent or unreadable,
   the app reports that explicitly and refuses direct installation; `Package.SignatureKind` alone is not a thumbprint.
   About displays the current variant/stream, offers the exact newer version, and rejects older, unsigned, mismatched
   signer or wrong-channel artifacts (a throwaway Preview offers only release instructions).
2. Automatic checking off/on is retained after hub restart and does not install or add background Desktop polling.
3. Active tracked game sessions, native Desktop takeover, Guard and WinUI tiling block staging without stopping those processes; after Return to Windows
   and normal shell exit, Install stages the update without abruptly closing the hub or other apps.
4. After normal close/reopen, the package identity/version and both WinUI/GPUI binaries match the new release; Settings,
   workspaces and startup choices survive. Registered Stable gets an informational Windows-managed update offer, never
   an in-app bypass; its App Installer association remains unchanged. Verify Windows can stage while the read lease is
   held. A sharing conflict, failed/interrupted download or Windows trust refusal leaves the existing version and taskbar
   intact, with no unlocked retry; no success is claimed before reopening.


- **Install (stable):** open `Helios-Desktop.appinstaller` from the latest release, or run
  `.\Install-Helios.ps1 -AppInstaller https://github.com/KB01111/helios/releases/latest/download/Helios-Desktop.appinstaller`
  in an ordinary PowerShell window. Windows then checks the feed at launch (at most every 12 hours) and in the
  background, and updates in place.
- **Preferences:** theme, shell state, tiling layouts and hub settings live in the package's `LocalState`.
  Upgrades and rollbacks keep them, and `Test-PackageLifecycle.ps1` checks this by hash. Uninstalling a package
  removes its `LocalState`; that is Windows behavior.
- **Interrupted update:** Windows installs a package whole or not at all. A damaged or cancelled update leaves the
  previous version installed and working, with its preferences. The lifecycle harness checks both cases.
- **Roll back one PC:** download the previous stable's `Helios-Desktop-<v>-x64.msix` and run
  `Add-AppxPackage -Path .\Helios-Desktop-<v>-x64.msix -ForceUpdateFromAnyVersion`. Preferences stay.
- **Roll back a bad stable (maintainer):** prefer rolling forward. Fix the bug on master, let the preview build, and
  promote it. Installed copies take the higher version automatically. The feed sets
  `ForceUpdateFromAnyVersion=false`, so re-marking an older release as latest stops new installs of the bad
  version but does not downgrade existing ones. Tell affected users to use the one-PC rollback above.
- **Getting Windows back:** if Helios Desktop misbehaves, press Ctrl+Alt+Shift+W (Return to Windows), or start
  **Helios Recovery** from Start (`helios-recover` in Run). Either one restores the Windows taskbar even with
  Helios Desktop and the hub both closed. See [the shell architecture](../architecture/gpui-shell.md#getting-back-to-windows).
