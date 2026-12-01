# To do

## Git FTP

- [x] **Real servers on Windows.** Tried against vsftpd 3.0.5 (FTPES and FTPS: with a self-signed
  certificate, an own certificate authority and without checks) and OpenSSH 10.3 (SFTP with a
  password and with an RSA key in PEM format, folders as `~/…` and absolute): first upload,
  changes, deletes and the log file work. Fixed on the way: FTPS on Windows (TLS 1.2, revocation
  checks with an own certificate authority) and the messages for what SFTP on Windows can't do.
- [ ] **Still to try on real servers:** the curls of macOS and Linux, active mode, other servers
  (ProFTPD, Pure-FTPd, FileZilla Server, IIS, a hosting provider's), and a folder uploaded earlier
  with git-ftp.
- [ ] **SFTP on Windows** goes through Git for Windows' curl, whose libssh2 knows only the
  diffie-hellman key exchanges and RSA keys in PEM format: servers with OpenSSH 10 in their default
  setup, Ed25519 keys and keys with a passphrase don't work. Windows' own OpenSSH (`sftp.exe` in
  System32\OpenSSH) knows them all and would avoid that.
- [ ] **SFTP on macOS** needs curl from Homebrew; the system's curl can't do SFTP. Falling back to
  OpenSSH's `sftp` would avoid that.

### Later

- [ ] SFTP: accept a new server's key in the dialog (show its fingerprint, then add it to
  `.ssh/known_hosts`), instead of connecting once with `ssh`.
- [ ] Show the uploaded commit of each target as a label in the history.
- [ ] git-ftp's experimental `download`, `pull` and `snapshot` (they need lftp there).
- [ ] SFTP with neither a key nor a stored password logs in with an empty password first (curl
  has no option against it), which servers count as a failed login: ask for the password before
  connecting instead.

## Custom commands

- [ ] **Any value in shell commands.** A value with characters the shell reads as syntax is now
  refused. Better: hand the values over as environment variables (YAGUI_REF …) on macOS and Linux
  and quote each one for cmd.exe, so that any branch name or path works.
- [ ] On Windows cmd.exe looks for a command's program in the repository's folder before PATH, so
  a repository can bring its own `code.cmd`. `NoDefaultCurrentDirectoryInExePath=1` would stop
  that, but then `build.cmd` without `.\` is not found either: decide.
- [ ] An empty ${file} or ${sha} (nothing selected) is filled in as nothing, so
  `git clean -fd -- ${file}` cleans everything: refuse it or ask first.

## Updater

- [ ] Linux: the update is downloaded and unpacked in the fixed folder /tmp/yagui-update, which
  another user of the computer could prepare. Use a private folder and take the program from the
  path the archive has.

## macOS

- [ ] **Try YAGUI on a real Mac.** The release workflow builds the macOS version, runs
  `--version` and `--write-icon`, and draws the window once (step "Window test (macOS)", picture
  kept as the artifact "yagui-macos-window"). Still to check by hand:
  - first start from the disk image and from Applications, with "Open Anyway";
  - Git: with only the Command Line Tools, and with Git, Git LFS and Git Flow from Homebrew
    started from Finder;
  - shortcuts: ⌘T, ⌘W, ⌘O, ⌘P, ⇧⌘T, ⌃Tab / ⌃⇧Tab, ⇧⌘H, ⌥⌘T, ⌥⌘O, ⌘R, ⌘, and zoom
    (⌘+ / ⌘- / ⌘0), also on a German keyboard; the symbols ⌘ ⇧ ⌥ ⌃ show in the menus;
  - "Open in" with the installed editors; Accounts shows the macOS Keychain and switching to
    another helper works;
  - an update from within the app: afterwards Finder shows the new version and
    `codesign --verify --strict YAGUI.app` passes; whether macOS asks again for folder access;
  - an app updated from 1.1.0: at its first start the new version signs it again.
- [x] The in-app update broke the app's signature: YAGUI.app is now signed again after an update
  and gets the new version in its Info.plist; an app updated by 1.1.0 is repaired at its first
  start.
- [x] Shortcuts used Control instead of Command.
- [x] Git from Homebrew was not found when YAGUI was started from Finder or the Dock.
- [x] "Open in" found no editors on macOS; the Accounts dialog described Windows credential
  helpers.
- [x] Docs: README and release notes say that YAGUI also runs from the disk image or any folder,
  that Git needs the Command Line Tools (or Homebrew), and how "Open Anyway" works.

### Later

- [ ] **A stable signature.** YAGUI is signed ad hoc, so macOS treats every update as a new app:
  it asks again for access to folders such as Documents, and the first start needs "Open
  Anyway". A Developer ID certificate with notarization (paid Apple Developer Program) solves
  both; a self-signed certificate kept in the CI secrets would at least keep the permissions.
  Both only help together with "Update the whole app": today the in-app update signs YAGUI.app
  again ad hoc on the user's Mac (refresh_app in src/updater.rs), which would replace the CI
  signature at the first update.
- [ ] **Command Line Tools missing.** Without them, YAGUI's first Git call brings up Apple's
  install dialog without warning. Check `xcode-select -p` first and explain what to install.
- [ ] **Update the whole app.** Ship the signed YAGUI.app as the update archive and swap the whole
  app instead of the program inside it, without signing it again. Needs care: the updaters
  already out there (1.1.0 and this one) copy only the program out of the archive.
- [ ] **Tests on macOS in CI.** The release workflow runs the tests on Windows and Linux only; on
  macOS it builds and draws the window once.
- [ ] **Names of the system's tools.** On macOS and Linux the labels still say "File Explorer" /
  "Datei-Explorer" and "Console" / "Konsole" (Finder, Terminal, the file manager there), and
  Preferences offers the Windows terminals (Windows Terminal, PowerShell, Git Bash), which
  "Open in Console" ignores there.

## Linux

- [x] "Open in" found no editors on Linux either: it now looks for `code`, `codium`, `subl`, `zed`
  and other launchers on PATH and in JetBrains Toolbox's scripts folder.
