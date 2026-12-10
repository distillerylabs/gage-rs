//! What a vault's key kind means end to end (ADR-0087): a new vault is
//! post-quantum, v3 keeps writing classic keys, a hand-edited list can
//! never produce a file sealed to both kinds, and the post-quantum sizes
//! stay inside the bounds gage reads with.

use crate::crypto::KeyKind;
use crate::crypto::vaultkey::VAULT_KEY_FILE;
use crate::entry::NewEntry;
use crate::prompter::FakePrompter;
use crate::recovery::{RECOVERY_DEVICE_LABEL, new_recovery_key};
use crate::storage::vaultconfig;
use crate::sync::gitrepo;
use crate::sync::remotesync::tests::SyncVault;
use crate::testsupport::keypair;
use crate::trust::recipient::recipient_tests::Fixture;
use crate::vault::lifecycle_tests::{Machine, NAME, passphrase};

/// The recipient stanza tags in an age file's header, in order, without
/// the random grease stanzas age adds to every file.
fn stanza_tags(file: &[u8]) -> Vec<String> {
    let header_end = file
        .windows(4)
        .position(|w| w == b"\n---")
        .expect("an age header");
    String::from_utf8_lossy(&file[..header_end])
        .lines()
        .filter_map(|l| l.strip_prefix("-> "))
        .map(|l| l.split(' ').next().unwrap().to_string())
        .filter(|tag| !tag.ends_with("-grease"))
        .collect()
}

/// What each kind's stanza is tagged.
fn tag_of(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Classic => "X25519",
        KeyKind::PostQuantum => "mlkem768x25519",
    }
}

// --- init creates v4 --------------------------------------------------------

#[test]
fn a_new_vault_is_post_quantum_throughout() {
    let m = Machine::new();
    let recovery = new_recovery_key(vaultconfig::CREATE_KEY_KIND).unwrap();
    let mut spec = m.spec(NAME);
    spec.recovery_key = Some(recovery.pubkey.clone());
    let made = crate::vault::Vault::init(&m.dirs, &spec, &passphrase()).unwrap();

    let file = vaultconfig::load(&spec.path.join(".gage/config.toml")).unwrap();
    assert_eq!(file.vault.format_version, 4);
    assert!(made.pubkey.starts_with("age1pq1"));
    assert!(recovery.secret.starts_with("AGE-SECRET-KEY-PQ-1"));
    let listed: Vec<(&str, &str)> = file
        .recipients
        .iter()
        .map(|r| (r.device.as_str(), r.pubkey.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            (crate::vault::lifecycle_tests::DEVICE, made.pubkey.as_str()),
            (RECOVERY_DEVICE_LABEL, recovery.pubkey.as_str()),
        ]
    );
    let key = std::fs::read(spec.path.join(VAULT_KEY_FILE)).unwrap();
    assert_eq!(stanza_tags(&key), ["mlkem768x25519", "mlkem768x25519"]);

    // This device's own identity is post-quantum, and writes post-quantum
    // entries.
    let identity = made.vault.unlock(&passphrase()).unwrap();
    assert_eq!(identity.kind(), KeyKind::PostQuantum);
    let id = made
        .vault
        .insert(
            &identity,
            NewEntry {
                title: "t".into(),
                value: "v".into(),
                ..NewEntry::default()
            },
            true,
            &FakePrompter::new(),
        )
        .unwrap();
    let entry = std::fs::read(made.vault.path.join(format!("entries/{id}.age"))).unwrap();
    assert_eq!(stanza_tags(&entry), ["mlkem768x25519", "mlkem768x25519"]);
}

// The rest of "init creates v4" (a second device enrolls and reads, `recipient
// add` re-encrypts, a removal rotates the MAC key) is proven by the suites
// that already prove them, now that their shared fixtures are v4. This pins
// that, so a fixture quietly going back to classic can't hollow them out.
#[test]
fn the_shared_vault_fixtures_are_v4() {
    assert_eq!(
        Fixture::new().vault.key_kind().unwrap(),
        KeyKind::PostQuantum
    );
    assert_eq!(
        SyncVault::new().vault.key_kind().unwrap(),
        KeyKind::PostQuantum
    );
    assert_eq!(
        crate::trust::trustcache_tests::TrustVault::new()
            .vault
            .key_kind()
            .unwrap(),
        KeyKind::PostQuantum
    );
}

// --- v3 still writes --------------------------------------------------------

/// Every recipient stanza of every file a v3 vault holds is classic.
fn all_classic(f: &Fixture) {
    let mut files = vec![f.vault.path.join(VAULT_KEY_FILE)];
    for id in f.vault.entry_ids().unwrap() {
        files.push(f.vault.path.join(format!("entries/{id}.age")));
    }
    for path in files {
        let tags = stanza_tags(&std::fs::read(&path).unwrap());
        assert!(!tags.is_empty());
        assert!(
            tags.iter().all(|t| t == "X25519"),
            "{}: {tags:?}",
            path.display()
        );
    }
    assert_eq!(
        vaultconfig::load(&f.vault.path.join(".gage/config.toml"))
            .unwrap()
            .vault
            .format_version,
        3
    );
}

#[test]
fn a_v3_vault_keeps_writing_classic_keys_and_stanzas() {
    let f = Fixture::of_kind(KeyKind::Classic);
    let identity = f.identity();
    let p = FakePrompter::new();
    let ids = f.seed(2);
    all_classic(&f);

    // edit, remove
    let mut entry = f.vault.read_entry(ids[0], &identity).unwrap();
    entry.value = "changed".into();
    f.vault.update(&identity, ids[0], &entry, &p).unwrap();
    f.vault.remove(&identity, &ids[1].to_string(), &p).unwrap();
    all_classic(&f);

    // recipient add, then remove (which rotates the MAC key)
    f.vault
        .add_recipient("phone-1", &f.other_key(), &identity, &p)
        .unwrap();
    all_classic(&f);
    f.vault
        .remove_recipient("phone-1", true, &identity, &p)
        .unwrap();
    all_classic(&f);

    // recovery rotate, which adds a recovery key of the vault's kind
    let recovery = new_recovery_key(KeyKind::Classic).unwrap();
    f.vault
        .rotate_recovery_key(&recovery.pubkey, &identity, &p)
        .unwrap();
    all_classic(&f);
    assert!(f.config_keys().contains(&recovery.pubkey));
    assert!(f.config_keys().iter().all(|k| !k.starts_with("age1pq1")));
}

// enroll/approve on v3, through two machines sharing a remote.
#[test]
fn a_v3_vault_enrolls_and_approves_with_classic_keys() {
    let a = SyncVault::of_kind(KeyKind::Classic);
    let (b, req) = crate::enrollment::approve_tests::enrolled(&a, "phone-1");
    assert!(req.pubkey.starts_with("age1") && !req.pubkey.starts_with("age1pq1"));
    crate::enrollment::approve_tests::approve_one(&a, &req).unwrap();
    b.vault.pull().unwrap();
    let identity = b.unlock();
    assert_eq!(identity.kind(), KeyKind::Classic);
    assert_eq!(a.vault.key_kind().unwrap(), KeyKind::Classic);
}

// --- encryption fails closed ------------------------------------------------

// A classic line hand-added to a v4 vault's `.age-recipients` never yields
// a file sealed to a mixed list: the write is refused before it encrypts.
#[test]
fn a_mixed_recipients_file_fails_the_write_and_seals_nothing() {
    let f = Fixture::new();
    let identity = f.identity();
    f.seed(1);
    let path = f.vault.path.join(".age-recipients");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!("{}\n", keypair(KeyKind::Classic).1));
    std::fs::write(&path, &text).unwrap();
    gitrepo::commit_all(&f.vault.path, "a hand edit").unwrap();
    let (head, ids) = (f.head(), f.vault.entry_ids().unwrap());

    // Even answering yes to every question.
    let p = FakePrompter::new().with_recipient_answers(&[true; 4]);
    let err = f
        .vault
        .insert(
            &identity,
            NewEntry {
                title: "new".into(),
                value: "v".into(),
                ..NewEntry::default()
            },
            true,
            &p,
        )
        .unwrap_err();
    let shown = format!("{err:?}");
    assert!(
        shown.contains("MixedKeyKinds")
            || shown.contains("OutOfSync")
            || shown.contains("InvalidRecipient"),
        "{shown}"
    );
    assert_eq!(f.head(), head);
    assert_eq!(f.vault.entry_ids().unwrap(), ids);
    for id in ids {
        let tags =
            stanza_tags(&std::fs::read(f.vault.path.join(format!("entries/{id}.age"))).unwrap());
        assert!(
            tags.iter().all(|t| t == tag_of(KeyKind::PostQuantum)),
            "{tags:?}"
        );
    }
}

// And the second line of defence on its own: the crypto layer refuses a
// mixed list outright, as `MixedKeyKinds`.
#[test]
fn the_crypto_layer_refuses_a_mixed_list() {
    let pq = crate::crypto::crypt::Recipient::parse(&keypair(KeyKind::PostQuantum).1).unwrap();
    let classic = crate::crypto::crypt::Recipient::parse(&keypair(KeyKind::Classic).1).unwrap();
    let err = crate::crypto::crypt::encrypt(b"x", &[pq, classic]).unwrap_err();
    assert!(
        matches!(err, crate::crypto::crypt::Error::MixedKeyKinds),
        "{err:?}"
    );
}

// --- sizes ------------------------------------------------------------------

// A v4 request with the longest legal device name stays under half the cap
// gage reads requests with, so the cap has headroom.
#[test]
fn a_v4_pending_request_is_under_half_the_read_cap() {
    let f = Fixture::new();
    let device = "a".repeat(crate::devicename::MAX_LENGTH);
    let (_, sealed) = f
        .vault
        .seal_enrollment(
            &device,
            &keypair(KeyKind::PostQuantum).1,
            &vaultconfig::UnlockMethod::Passphrase,
            crate::enrollment::fixtures_tests::DAY,
        )
        .unwrap();
    assert!(
        sealed.len() < crate::enrollment::MAX_PENDING_REQUEST_BYTES / 2,
        "{} bytes",
        sealed.len()
    );
}

/// The most a v4 entry sealed to ten recipients may take: 15,900 bytes
/// measured with age 0.13, about 1.55 KB per post-quantum stanza, plus
/// about 10% headroom. Tight on purpose, so a regression in the
/// per-stanza cost shows here.
const TEN_RECIPIENT_ENTRY_CEILING: usize = 17 * 1024;

#[test]
fn a_v4_entry_with_ten_recipients_stays_under_its_ceiling() {
    let f = Fixture::new();
    let identity = f.identity();
    let p = FakePrompter::new();
    for i in 1..10 {
        f.vault
            .add_recipient(&format!("device-{i}"), &f.other_key(), &identity, &p)
            .unwrap();
    }
    assert_eq!(f.config_keys().len(), 10);
    let id = f.seed(1)[0];
    let bytes = std::fs::read(f.vault.path.join(format!("entries/{id}.age"))).unwrap();
    assert_eq!(stanza_tags(&bytes).len(), 10);
    assert!(
        bytes.len() < TEN_RECIPIENT_ENTRY_CEILING,
        "{} bytes",
        bytes.len()
    );
}
