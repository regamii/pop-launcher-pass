# Security policy

pop-launcher-pass sits between your launcher and your password store. If you
find a way it exposes something `pass` protects, report it privately.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting: on this repository's
**Security** tab, choose **Report a vulnerability**. Only the maintainer sees
the report. Please don't open a public issue, pull request or discussion for
a vulnerability.

A useful report says:

- what an attacker can do, and what they need first (local access, a crafted
  entry name, control over a config file, ...);
- the steps to reproduce it, with the plugin version (`pop-launcher-pass
  --version`), your distribution and desktop;
- whether `pass` itself behaves the same way, if you know.

One person maintains this project; expect an answer within a week. After the
fix ships, the maintainer publishes the advisory and credits you, unless you
ask not to be named.

## Supported versions

Only the latest release gets security fixes.

## Scope

In scope: anything where this plugin weakens what `pass` already protects.
For example:

- a password, OTP code or decrypted entry reaching somewhere it shouldn't:
  stdout, the log file, a notification, a process's command line, or memory
  left unwiped (see [Security](README.md#security) for what the plugin does
  on purpose);
- an entry name, query or config value that makes the plugin run a different
  program or pass a name as an option;
- files or directories the plugin creates with permissions that are too
  wide;
- a release archive that doesn't match its checksum or provenance
  attestation.

Out of scope, and better reported upstream:

- `pass`, `passage`, `gpg`, pinentry, the clipboard tools or pop-launcher
  themselves;
- anything that needs an attacker who can already run code as your user: they
  can read your clipboard and talk to your gpg-agent without this plugin;
- entry names showing up where the README says they do (helper command line,
  log, notifications). Entry names are file names in `pass` and aren't
  secret.
