# Vaults

A vault is the unit of trust in `gage`: it has its own git repository, its
own list of recipients (who can decrypt it), and its own default decryption
method. You can have as many vaults as you want (`personal`, `work`,
`shared-family`), each with a different security posture. If you need a
different set of readers for a subset of secrets, that's a new vault, not a
subdirectory of an existing one.

## Creating a vault

```
gage init <name> [--recipient PUBKEY ...]
                 [--dir PATH] [--remote URL] [--device NAME]
                 [--type git] [--method passphrase]
                 [--no-recovery-key | --recovery-key-out FILE]
```

`init` generates this device's identity for the new vault, then creates
the vault's directory, writes its committed config (`.gage/config.toml`),
its recipient list (`.age-recipients`), a `.gitignore` and a
`.gitattributes`, makes one git commit of all of it, and registers the
vault on this machine. It prints this device's name and public key: the
key is what you hand another device's `recipient add`. By default it also
makes the vault's [recovery key](#the-recovery-key) and shows it once.

A new vault uses **post-quantum keys** (format 4): the device key starts
`age1pq1…`, and its private half and the recovery key start
`AGE-SECRET-KEY-PQ-1…`. These are hybrid keys, ML-KEM-768 combined with
X25519, so a recording of the vault can't be decrypted later by a quantum
computer. A public key is about 1,960 characters, so copy it rather than
retype it; the private keys stay short (77 characters). A vault made
by an older `gage` holds classic keys (format 3) and keeps working as it
did. To move one to post-quantum keys, see
[Moving a vault to post-quantum keys](#moving-a-vault-to-post-quantum-keys).

Before asking for anything, it refuses:

- a name that's already registered (exit `1`, `conflict`);
- an unknown `--type` or `--method`, an invalid `--device`, or a malformed
  `--recipient` (exit `2`, `usage`);
- `--device recovery-paper-key`, a name reserved for the recovery key
  (exit `2`);
- a run with no terminal that passes neither recovery-key flag, both flags
  together, or a `--recovery-key-out` destination it can't or shouldn't
  write (exit `2`). See [The recovery key](#the-recovery-key).

A target directory that exists and isn't empty, or a target that isn't a
directory at all, is refused too (exit `1`), after the passphrase prompt.
The identity generated for it is removed again, so a failed `init` leaves
no key and no vault behind and can simply be retried.

The same goes for the last step. If the vault can't be registered, because
the global config can't be written or another process took the name
meanwhile, `init` removes the new vault and its identity before reporting
the failure. A target directory you made yourself is emptied, not removed.

### The passphrase

`init` asks you to choose a passphrase, twice: there is nothing to check a
new passphrase against, so a typo would otherwise only surface at the next
unlock. It protects this device's private key, stays on this device, and
**cannot be recovered or reset**. An empty passphrase is refused. The
prompts go to stderr, so they never end up in redirected output; when stdin
is a terminal, what you type isn't echoed. When stdin isn't a terminal
(a script), each answer is one line of stdin.

If no passphrase is given (end of input, or three attempts that never
matched), `init` exits `5` (`locked-or-auth`) having created nothing.

The [entry commands](entries.md) unlock the vault with the same
passphrase. A wrong one is re-asked, up to
three attempts in all, then exits `5`; a missing identity file is `5` too.
A damaged identity file is `1` (`conflict`) and is never re-asked, since no
passphrase can fix it.
A vault whose files are gone from where its registration points (deleted,
or half-removed) is `3` (`not-found`), before any passphrase is asked for,
rather than unlocked and listed as empty. Forget it with `gage vault remove`
and `gage clone` it again.

### The identity file

The private key is stored, wrapped with your passphrase (age's scrypt, at
a work factor of 2^19), at
`$GAGE_DATA/identities/<vault-id>/<device>.age`: outside the vault, so it
is never committed or synced. The directory is `0700` and the file `0600`.
On Unix, a file others can read is refused at unlock (exit `5`) until its
mode is tightened ([ADR-0073](../decisions/0073-identity-file-mode.md)).
The file is an ordinary passphrase-encrypted age-keygen key file, so the
stock age tool can use it too (`age -d -i <device>.age ...`). For a
post-quantum key that takes age 1.3 or later (or rage 0.13 or later).

The directory is named by the vault's id, not its name; a plaintext
`vault-name.txt` beside the key says which vault it belongs to, for when
you back the file up by hand. Nothing reads it. Losing the identity file
loses this device's access to the vault: there is no copy, by design.

While a vault is unlocked, `gage` keeps the key in memory it asks the OS
not to swap out, and wipes it when it's done. Where the OS refuses (a low
`ulimit -l`, some containers), `gage` warns once and carries on. Core
dumps are disabled for the whole process; on Windows, which has no direct
equivalent, `gage` suppresses the crash dialog that would offer to write
one, which is a narrower guarantee.

### The options

- **`--recipient`** adds another recipient alongside this device's own key,
  for someone whose public key you already hold. It can be repeated; keys
  are written in the order given, after this device's, labelled
  `recipient-2`, `recipient-3`, and so on. A recipient must be a
  post-quantum `age1pq1…` public key. A classic `age1…` key, a plugin
  recipient such as `age1yubikey1…`, and a private key are refused
  (exit `2`): one age file can't be encrypted to post-quantum and classic
  keys together, and every entry is encrypted to every recipient.
- **`--dir`**: without it, the vault is created at
  `$GAGE_DATA/vaults/<name>` (see [Configuration](configuration.md)).
- **`--device`** names this device: the label on its recipient entry and
  the name of its identity file. Without it, the name is your hostname,
  normalized: lowercased, cut at the first `.`, anything outside
  `a-z 0-9 . _ -` replaced with `-`. An explicit name must already be
  valid; it's refused rather than rewritten into a different one. If your
  hostname normalizes to nothing usable, `init` asks you to pass
  `--device`.
- **`--method`** sets the vault's *default* identity method, recorded in
  its committed config as a suggestion for devices joining later. Each
  device's actual method is local config and can differ. `passphrase` is
  the default and, today, the only option.
- **`--type`** is the vault's backing store. `git` is the default and the
  only option.

- **`--remote`** gives the vault an `origin` and publishes its first
  commit straight away. Without it the vault starts local-only, and
  `gage git set-remote` can give it a remote later (see below). See
  [Git remotes and authentication](git-and-auth.md).
- **`--vault-token`** (with `--remote`) prompts for a token stored for this
  vault only, rather than for its host. See
  [A token for one vault](git-and-auth.md#a-token-for-one-vault).
- **`--no-recovery-key`** and **`--recovery-key-out FILE`** change what
  happens to the recovery key; see the next section.

### The recovery key

By default `init` also generates an **offline recovery key** and registers
it as a second recipient, labelled `recovery-paper-key`. It shows the
private key once on stderr, as text and as a QR code, with what to do with
it, then asks you to type its last six characters back so you know you
have it. `gage` keeps no copy. The key is unencrypted and reads every
secret in the vault, so it needs storing with care: see
[Storing your recovery key](identities-and-recipients.md#storing-your-recovery-key).

- **`--recovery-key-out FILE`** writes the key to a new `0600` file instead
  of showing it, for a run with no terminal. The file must not already
  exist. It must not be inside a vault or under `$GAGE_DATA`, because
  `gage` deletes files in both. An empty `FILE` is refused. All of this is
  checked before anything is created.
- **`--no-recovery-key`** skips it. That leaves this device's identity file
  as the only way into the vault; `gage recovery rotate` adds one later.
  The two flags can't be combined.
- **With no terminal and neither flag**, `init` refuses before creating
  anything, rather than write an unencrypted key into a log. Showing the
  key needs both stdin and stderr to be a terminal: `gage init foo
  2>build.log` refuses too.
- **If the re-type doesn't match** after three tries, `init` exits `1`
  (`conflict`), but the vault is created and the key is one of its
  recipients. It's worth saving from the screen, and if it's already gone,
  `gage recovery rotate` replaces it.
- **The label `recovery-paper-key` is reserved**, with or without a
  recovery key. `--device recovery-paper-key` is refused here, and by
  `identity add`, `recipient add` and `recovery enroll`.
  `gage recovery rotate` replaces whatever holds the label, so a device
  there would be locked out by its own rotation.

`init` is one-shot only: it creates a vault rather than operating on one.

## Moving a vault to post-quantum keys

```
gage vault import --from <old-vault> [--to <new-vault>]
```

A vault made by an older `gage` uses classic X25519 keys: `vault info`
says ``format: 3 (classic keys; see `gage vault import`)``. Anyone who
copies its ciphertext today, from the git remote, a backup or a stolen
laptop, could decrypt it later with a large enough quantum computer. A vault's keys can't be changed in
place, so moving to post-quantum keys means a new vault and an import:

1. **Create the new vault**, on a device that can read the old one:
   `gage init personal-pq --remote <new-remote-url>`. It gets post-quantum
   keys and a new recovery key, which replaces the old vault's. Store it
   the same way. Use a new remote, not the old vault's.
2. **Import:** `gage vault import --from personal --to personal-pq`. It
   asks for both vaults' passphrases and copies every entry into the new
   vault in one commit, which it pushes. Without `--to`, the destination
   is the current vault.
3. **Enroll your other devices and people in the new vault**, with
   `gage clone` and the usual [enrollment](enrollment.md) or
   `recipient add`. Their old keys are classic and can't be added: each
   device makes a new post-quantum key when it joins.
4. **Check the new vault**, then **retire the old one**: on each device,
   `gage vault remove personal`, then `gage vault set-default personal-pq`
   if the old vault was the default. `vault remove` only forgets the vault
   on this machine; delete the old remote yourself (see below).

What import keeps and what it doesn't:

- Each entry keeps its title, description, value, fields, and its
  `created`, `updated` and `updated_by` dates.
- Each entry gets a new id, so a script that addresses entries by id needs
  the new ones. Titles carry over unchanged.
- Entry history isn't copied. The old vault keeps its history until you
  delete it.
- The old vault isn't changed at all, so you can check the new one against
  it before retiring it.

Import refuses, before asking for any passphrase:

- an old vault that isn't format 3, a new vault that isn't format 4, or
  the same vault twice (exit `2`);

and, once both vaults are unlocked:

- a new vault that already holds entries (exit `1`). Import copies a whole
  vault into an empty one and never merges. To start again, re-create the
  new vault with `gage init`.

If anything fails part way, including a source entry that can't be read,
the new vault is put back as it was and nothing is committed. A push that
fails leaves the commit in place and says so, as any other write does;
`gage sync` publishes it later. The new vault's recipient list goes
through the usual
[recipient-change confirmation](identities-and-recipients.md#the-recipient-change-confirmation)
before anything is encrypted to it.

**What import can't protect.** The old vault's ciphertext is still
classic. Every copy of it, on its remote, in its git history, in backups
and in other people's clones, stays open to anyone who recorded it and
later has a quantum computer. Import can't reach those copies. So:

- **Rotate the secrets that matter**: change the passwords and tokens
  themselves and store the new values in the new vault. A secret that has
  changed since the old vault was recorded is worth nothing to whoever
  recorded it.
- **Delete the old remote** where you can, and the old clones once every
  device has moved. That doesn't help against a copy already made, but it
  stops new ones being made.

Post-quantum keys are larger. Every entry carries about 1.5 KB per
recipient, so a vault with many recipients grows, and commands that
re-encrypt every entry (`recipient add`, `recipient remove`,
`recovery rotate`) take longer than before.

An older `gage` can't open a format 4 vault: it stops with "upgrade gage"
and changes nothing. Upgrade `gage` on every device that will use the new
vault before you enroll it. This version still reads and writes format 3
vaults, so each device can move when it's ready.

## Backing up a vault

```
gage sync
gage vault backup [<name>] --out FILE
gage vault restore [<name>] --in FILE
```

A vault can otherwise be opened only with a device's identity or the
[recovery key](identities-and-recipients.md#storing-your-recovery-key). A
backup is one file holding the vault's entries, opened by a passphrase you
choose. Without `<name>`, both commands act on the current vault.

**Run `gage sync` first.** A backup holds what this device's copy of the
vault holds, so it misses anything another device wrote and you haven't
pulled.

```
$ gage vault backup personal --out ~/personal.age
Enter passphrase for vault "personal" (device laptop):
gage: the backup will hold every secret in "personal", and is only as strong as its
gage: passphrase. gage can't recover that passphrase.
Value for "backup passphrase":
Value for "backup passphrase again":
gage: backed up 12 entries of personal to /home/you/personal.age
```

- **The file holds every secret in the vault**, and anyone who has it can try
  passphrases against it for as long as they like. Choose a long one. gage
  keeps no copy of it and can't recover it.
- **It holds the current entries only:** each one's title, description,
  value, fields, dates and last writer. It leaves out entry history, the
  recipient list, every key, the remote and pending enrollment requests.
- **Nothing you do to the vault later changes a backup already made.**
  Removing a recipient or rotating a key doesn't affect it, and an entry you
  delete stays in it. Delete old backups you no longer need.
- `--out` must name a new file. gage never overwrites one, and refuses a
  path inside any vault or inside gage's data directory. On Linux and macOS
  the file is readable only by you.
- One entry that can't be read fails the whole backup, and no file is
  written. So does an empty vault.

### Restoring

Restore fills an empty vault, on this device or another. Create one first:

```
$ gage init personal-restored
$ gage vault restore personal-restored --in ~/personal.age
Value for "backup passphrase":
Enter passphrase for vault "personal-restored" (device laptop):
gage: restored 12 entries into personal-restored
```

Every entry keeps what the backup held, and gets a new id. The restore is one
commit, which is pushed: if anything fails, the vault is left as it was. A
vault that already has entries is refused, before anything is asked, so
restore never merges.

A wrong passphrase is asked for again, up to three times. A file that is
damaged, isn't a backup, or was made by a newer `gage` is refused at once.

### At a terminal only

Both commands ask for the backup's passphrase, so both need a terminal and
neither is available in a session or a script. `GAGE_PASSPHRASE` answers
neither prompt.

### Opening a backup without gage

The file is a standard [age](https://age-encryption.org) file. `age` opens it
with the backup's passphrase alone:

```
age -d -o personal.yaml ~/personal.age
```

The result is plain YAML holding every secret
([format](../format/backup-v1.md)). Delete it as soon as you have what you
need.

## Cloning an existing vault

```
gage clone <remote-url> [--name NAME] [--dir PATH] [--device NAME] [--vault-token]
```

Clones the git repository and reads its `.gage/config.toml` to learn the
vault's default decryption method. Cloning does **not** grant you access.
A clone that fails, or that can't be registered, is removed again, so it can
simply be retried.

`--vault-token` prompts for a token to clone with, used in place of the
host's and stored for this vault only. See
[A token for one vault](git-and-auth.md#a-token-for-one-vault).

If this machine holds no identity for the vault, `clone` says so and, on a
terminal, offers to set up an enrollment request right there:

```
gage: cloned "personal" to ~/.local/share/gage/vaults/personal
This device holds no identity for "personal", so it can't read anything here yet.
Set up an enrollment request now? [Y/n]
```

Saying yes runs exactly what `gage identity enroll` does, under the device
name `clone` already resolved, so `clone --device X` followed by `y`
publishes a request naming `X`. Saying no, or cloning without a terminal,
prints the manual path instead and exits `0`. Either way you can run
`gage identity enroll` later. See [Adding a device](enrollment.md).

The condition `clone` tests is "does this machine hold a wrapped identity
file for this vault at all", not "is this device's key in the recipient
list", which can't be answered without unlocking. A machine that *does* hold
an identity for the vault is left alone with no message and no prompt, even
if that key was never added as a recipient. Run `gage identity enroll`
explicitly in that case; it reuses the existing key rather than generating
a second one.

## Listing and inspecting vaults

```
gage vault list
gage vault info [<name>]
```

`vault list` prints every registered vault, sorted, with the default one
marked `*`.

`vault info` shows a vault's name, id, type, default method, recipient
count, format, and (for the `git` type) its remote and clean/dirty status.
A format 3 vault holds classic keys; `gage vault import` moves its entries
into a new format 4 (post-quantum) vault. With no
name it reports on the default vault.

```
$ gage vault info
name: personal
id: 208a0837-10f0-4024-b564-ffadc204c69f
type: git
method: passphrase
recipients: 1
format: 4 (post-quantum keys)
remote: (none)
status: clean
```

The **id** is a UUID minted at `init` and committed in the vault's own
`.gage/config.toml`, so every clone of a vault shares it. It's what `gage`
keys this device's local state by, which is why two unrelated vaults that
happen to be called `personal` on one machine never collide. See
[Configuration](configuration.md).

`status: dirty` means the vault's working tree has changes that aren't
committed, untracked files included.

### When `vault info` refuses

The committed `.gage/config.toml` is plaintext that anyone who can push to
the vault can edit, so `gage` checks it before using anything in it. These
all exit `1` (`conflict`), and nothing is reported from the file:

- **An unrecognized `format_version`.** This `gage` reads formats 3
  (classic keys) and 4 (post-quantum keys). A vault written by a newer
  `gage` asks you to upgrade `gage`. A vault written by an older one (or with no
  `format_version`) asks you to re-create it. Format 2 added the vault id,
  and there is no id to invent for a vault that never had one. Format 3
  added the vault's MAC key and a tag on every entry, and an older entry
  has no tag to check, so a format 2 vault is refused, not upgraded in
  place. `clone` refuses it the same way and leaves nothing registered.
- **A recipient key of the wrong kind.** A format 4 vault holds only
  post-quantum keys, and a format 3 vault only classic ones. A key of the
  other kind in `.gage/config.toml`, however it got there (a merge, a hand
  edit), is refused rather than encrypted to.
- **An id or a recipient's device name that isn't safe.** Both become file
  names on this machine, so one that could escape its directory
  (`../../etc/x`, `/etc/passwd`, a separator) is refused, never cleaned up.
- **A registration that points at a different vault.** If the id this
  machine recorded at `init` doesn't match the id the vault at that path
  carries (a vault re-created at the same path, a registration edited by
  hand), `gage` refuses rather than letting either side win, and tells you
  to re-register it.

## Selecting which vault a command targets

There is one concept for "which vault does this apply to", spelled two ways
depending on mode:

- **One-shot mode:** `-u|--use NAME` on any single command.
- **Session mode:** `use <name>` as its own line, which switches what every
  subsequent command in that session targets.

```
$ gage show github-token --use personal      # one-shot
gage> use personal                           # session
personal🔓 gage> show github-token
```

If you omit `--use` in one-shot mode, `gage` falls back to your configured
default vault.

## Changing the default vault

```
gage vault set-default <name>
```

Changes which vault commands use when none is given, persistently, in your
global config. The first vault you register becomes the default
automatically.

## Setting a vault's remote

```
gage git set-remote <name> <url>
```

Sets (or changes) the vault repository's `origin`, and records it in your
global config, in one step so the two never drift apart. Nothing is
contacted. gage never shells out to `git`: remotes are set through the git
library it links.

## Removing a vault (locally)

```
gage vault remove <name>
```

This forgets the vault in your local config. It does **not** delete the
vault's directory, its git repository, or its remote: if you want the data
gone, delete those yourself. It reads nothing from the vault, so it works
even when the vault's files have already been moved or deleted. Removing
the default vault leaves no default until you set one.

The vault's [own token](git-and-auth.md#a-token-for-one-vault) is deleted,
unless another registration is a clone of the same vault. The host's token
is kept.

Afterwards it may offer to delete this device's identity file for the
vault (the wrapped private key under `$GAGE_DATA/identities/`), but only
when that file is orphaned: the vault's recipient list, read fresh from
disk, no longer holds this device's **public key**. Keys are compared,
never labels, so a device renamed in the list still counts as listed. The
offer is always a `[y/N]` question, and a bare Enter keeps the file, so a
scripted `vault remove` keeps it by construction:

```
laptop-1's key is no longer a recipient of "personal". Delete this device's identity file for it?
  ~/.local/share/gage/identities/208a0837-.../laptop-1.age
This is the only copy of that private key, and deleting it cannot be undone. [y/N]
```

Every other case keeps the file and says why on stderr, so a key that
might still be the only way into a vault is never deleted quietly:

- the key is still a recipient, under any label (the message names it and
  how to remove it first, with `gage recipient remove ... --reencrypt`
  from another device)
- no public key is recorded for this device
- the registration points at a different vault than the one on disk
- the recipient list can't be read
- you declined

With no identity file, or no device or vault id recorded, there is
nothing to say. The trust cache for the vault is always deleted, as
before.
