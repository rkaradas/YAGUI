# YAGUI – Yet Another Git User Interface

A friendly desktop Git client for Windows, macOS and Linux (Rust, egui). Every Git command is
available as a button or dialog, and YAGUI always shows which command it runs and what it does.

## Features

- History with branch graph, commit details with inline diffs, file tree
- Local changes as a folder tree: stage, unstage, stash, discard or commit whole folders;
  stage, unstage or discard single hunks
- Diffs in one column or side by side, with a toolbar for ignoring whitespace, showing
  invisible characters, word wrap, more or fewer lines around each change and the entire file
- All Git commands in a searchable, explained command view and in Quick Launch (Ctrl+P, on macOS ⌘P)
- Repository Manager, workspaces, tab list, statistics and treemap
- Branch, tag, stash, remote, rebase (interactive), cherry-pick, bisect, worktrees, submodules,
  Git Flow and Git LFS
- Git FTP: uploads to an FTP, FTPS or SFTP server only what changed since the last upload,
  compatible with git-ftp (which need not be installed)
- SSH keys, HTTPS accounts (credential helper), preferences and per-repository settings
- Light and dark theme, English and German

## Install

Download the file for your computer from the
[releases](https://github.com/rkaradas/YAGUI/releases):

| System | File | How |
|---|---|---|
| Windows | `YAGUI-Setup-<version>-windows-x64.exe` | Run it and click Install (no administrator rights). Uninstall via Settings > Apps or Help > Uninstall YAGUI. |
| Windows (portable) | `yagui-<version>-windows-x64.exe` | Run it from anywhere. |
| macOS | `YAGUI-<version>-macos-universal.dmg` | Drag YAGUI into Applications, or start it right from the disk image or any other folder. Not notarized: macOS blocks the first start; then click "Open Anyway" in System Settings > Privacy & Security within about an hour and confirm with your login password (macOS 14 and older: right-click > Open). |
| Debian/Ubuntu | `yagui_<version>_amd64.deb` | `sudo apt install ./yagui_<version>_amd64.deb` |
| Other Linux | `yagui-<version>-linux-x64.tar.gz` | Unpack, then `./yagui --install` (adds a menu entry and the `yagui` command). |

Git must be installed; on macOS Apple's Command Line Tools (`xcode-select --install`) or Git from
Homebrew or MacPorts. On Linux YAGUI needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12 and
newer). Command line options: `yagui --help`.

## Updates

YAGUI looks for a new release once a day (Help > Check for Updates; can be turned off there).
"Download and install" replaces the program and restarts it. For a private repository, sign in
to GitHub under File > Accounts so YAGUI may read the releases. Installed from the .deb (or in a
folder you may not write to), YAGUI points to the release page instead: install the new package
from there. The same goes for YAGUI started from the macOS disk image, which is read-only.

## Git FTP

Repository > Git FTP uploads a repository to a web server that only offers FTP or SFTP. The server
keeps the commit that was uploaded last in `.git-ftp.log`; the next upload sends only the files
that changed since then and deletes the ones that were removed. The dialog shows what an upload
would do before anything is sent.

It follows [git-ftp](https://github.com/git-ftp/git-ftp) and keeps its files, so both can be
used on the same server folder (git-ftp need not be installed):

- Settings are `git-ftp.*` in the repository's config, one set per target ("scope"), e.g.
  `git-ftp.live.url`. Addresses: `ftp://`, `ftpes://` (FTP with TLS, required), `ftps://`
  (implicit TLS) and `sftp://`. A password is either stored there (unencrypted, like git-ftp
  does) or typed in the dialog and kept while YAGUI runs; a password command and, on macOS, the
  Keychain work too.
- `.git-ftp-ignore` leaves files out (shell patterns), `.git-ftp-include` adds files Git does not
  track (`!file`, or `file:source` to upload `file` whenever `source` changed), `.git-ftp-config`
  holds shared settings, and `syncroot` uploads only one folder of the repository.
- The hooks `pre-ftp-push` (can stop the upload) and `post-ftp-push` run as git-ftp runs them.
  Submodules go into their folder with their own `.git-ftp.log`.

Files are uploaded as they are in the folder, so uncommitted changes must be committed or stashed
first: also in submodules (whatever Git is told to ignore there) and in files marked
skip-worktree or assume-unchanged. If something is checked out or changed while the upload runs,
it stops, and the server's log keeps the commit it had. Files that can't be sent (missing in a
sparse checkout, a submodule that isn't checked out, links that lead out of the repository or
into `.git`) stop the upload instead of being skipped, since the server would otherwise count as
having them; leave them out with `.git-ftp-ignore`.

When `.git-ftp-config` in the repository decides where the login goes (address, user, proxy,
certificate checks), YAGUI shows those values and connects only after a click. A proxy
(`git-ftp.proxy`, else Git's `http.proxy`) is always used as a tunnel, so FTP stays FTP and FTPES
keeps its TLS. SFTP checks the server's key against `.ssh/known_hosts` in your user folder; add it
by connecting once with `ssh` (without that file curl would check nothing, so YAGUI doesn't log in).
On SFTP the folder in the address starts at the server's root, unless it starts with `~/`
(`sftp://example.com/~/public_html`). Folders that become empty stay on the server, as with git-ftp.

The transfer uses curl: on Windows its own (SFTP: the curl of Git for Windows), on macOS
`/usr/bin/curl` (SFTP needs `brew install curl`), on Linux the system's. git-ftp's experimental
download, pull and snapshot are not included.

On Windows:

- FTPS and FTPES use TLS 1.2: with TLS 1.3, Windows' curl does not always reuse the login's TLS
  session on data connections, which servers such as vsftpd require. A certificate file for an own
  certificate authority is accepted also when the certificate names no place to check for
  revocation.
- SFTP goes through the curl of Git for Windows, which knows only the older key exchanges and RSA
  keys. The server must offer `diffie-hellman-group14-sha256` or `diffie-hellman-group16-sha512`
  (OpenSSH 10 switched them off by default; `KexAlgorithms +diffie-hellman-group14-sha256` in its
  `sshd_config` allows them again) and have an RSA key. Note that key with
  `ssh -o HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256 -p <port> user@host`. Log in with a password,
  or with an RSA key in PEM format without a passphrase (convert a copy with
  `ssh-keygen -p -m PEM -f <copy>`); Ed25519 and ECDSA keys don't work with it. Where a server
  can't do this, use FTPES.

## Versions and releases

The version is in `Cargo.toml` (Semantic Versioning); `yagui --version` and Help > About show it
with the commit it was built from. Changes are listed in `CHANGELOG.md`.

To publish a release:

1. Set the new version in `Cargo.toml`, add its section to `CHANGELOG.md`, commit.
2. Create the tag `v<version>` (e.g. `v1.2.0`) and upload the branch and the tag to GitHub.
3. GitHub Actions (`.github/workflows/release.yml`) builds Windows, Linux and macOS and posts
   the release with all files and checksums. Until all three builds have passed, the release
   stays a draft; after a failure, "Re-run failed jobs" continues (after moving the tag, start a
   new run instead). A published release is never changed; to build a version again, tag a new
   one. If the tag push starts no run, start it by hand: Actions > Release > Run workflow, and
   under "Use workflow from" pick the tag.

## Build

```
cargo build --release
```

The program is `target/release/yagui` (`yagui.exe` on Windows). Git must be installed and on the
PATH. On Linux a C toolchain is enough (Debian/Ubuntu: `build-essential`): the graphics, font
and window system libraries are loaded at runtime, and file dialogs go through the desktop
portal (xdg-desktop-portal).

`yagui --screenshot shot.png [--repo <folder>]` writes a picture of the window once the repository
has loaded (at most 10 seconds), and exits.

If YAGUI stutters on a computer, start it with the environment variable
`YAGUI_PERF_LOG=<file>`: it then writes how long each Git call, each command and each slow
frame took, and which graphics adapter draws the window (Help > About shows it too). When
drawing is the slow part, another graphics interface may help: on Windows `WGPU_BACKEND=dx12`,
`vulkan` or `gl`, on Linux `vulkan` or `gl` (macOS has only Metal; don't set it there).
