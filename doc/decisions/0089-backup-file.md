# ADR-0089: A vault backup is its own versioned file, sealed to a passphrase

- Status: Accepted
- Origin: [#298](https://github.com/distillerylabs/gage-rs/issues/298) (plan:
  [vb1-backup-restore](../implementation/05_vault-backup/plans/vb1-backup-restore/index.md)),
  implemented in [#299](https://github.com/distillerylabs/gage-rs/issues/299)
- Extends: [ADR-0024](0024-scrypt-hook.md) and
  [ADR-0065](0065-entry-authentication.md)

## Context

Only a device identity or the recovery key opens a vault. The
[security model](../design/security-model.md) tells people to keep
independent backups, and any backup sealed to those keys is lost with them.

A file that holds a vault's entries is a new artifact, and the format rule
answers a new artifact with a `format_version` bump. That version belongs to
a vault, though, and no vault changes here.

## Decision

**A backup is one age file with one scrypt recipient, a passphrase.** It is
written at the identity file's work factor and read under the same cap. It
has no public-key recipient, so losing every key doesn't lose the backup, and
a v4 vault's entries gain no classic layer to attack. Stock `age -d` opens it
without gage.

**Its plaintext is a header, then every current entry as the vault stores
it**, less the entry's id and `auth` line. Both mean something only in the
vault they came from. History, recipients and keys are left out.

**The file has its own version**, `gage_backup` in its header, specified in
[backup-v1.md](../format/backup-v1.md) and pinned by a golden fixture.
`format_version` doesn't change. The
[format README](../format/README.md#the-rule) states the exception. A change
to the file adds `backup-v<N>.md` and a fixture beside the old ones, and
later builds keep reading version 1.

**The version is checked before anything else in the plaintext**, and the
header stays the first document in every version, so an old build reports a
newer file as newer and not as damaged. Unknown header keys are ignored.
Anything a reader must understand takes a new version.

**A backup is all or nothing, and checks itself.** One entry that can't be
read fails it. The finished plaintext is parsed back and compared with every
entry before it is encrypted, because nobody finds out a backup is bad until
they need it.

**A restore fills an empty vault in one commit, or changes nothing.** It
shares its order with `vault import` (`Vault::fill_empty`): reset, refuse a
vault with entries, check recipient trust, write, commit, and roll back on
failure. It never merges. Entries keep their dates and last writer, and get
fresh ids and the destination's own `auth` tag.

**A restore's commit message is `gage: vault import`.** A new message shape
would be a format change, and to a vault's history the two are the same
event: entries that came from elsewhere, all at once.

**The library takes the passphrase as an argument** and returns or accepts
the file's bytes, as it does for an enrollment code
([ADR-0038](0038-enroll-prompter.md)). `Prompter` doesn't change. An empty
passphrase is refused by the library. Any other judgment of its strength is
the frontend's.

## Consequences

- The file can be guessed at offline by anyone who has it, and is as strong
  as its passphrase. gage can't recover a forgotten one.
- A backup outlives every change to the vault. Removing a recipient or
  rotating the MAC key does nothing to files already made.
- An entry's `auth` tag doesn't travel, so what vouches for a restored entry
  is the passphrase: whoever knows it can make a file that restores.
- A backup crosses formats 3 and 4 in either direction, because an entry's
  body is the same in both.
- Git history can't tell a restore from an import.
- Making or opening a backup holds every entry in memory at once. The
  plaintext buffers are wiped when dropped, and no error quotes them.
