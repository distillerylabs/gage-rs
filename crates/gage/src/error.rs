//! What kind of failure a library error is, and what would fix it, said
//! without a frontend's vocabulary (ADR-0054). Every error enum implements
//! [`HasKind`]; a frontend decides what a kind becomes (`gage-cli` maps it
//! to an exit code, ADR-0037) and how a [`Remedy`] is offered (`gage-cli`
//! names the command to run; a GUI might show a button).

/// The kinds of failure a frontend treats differently. There is no
/// success kind: a kind describes an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// A state a human must resolve: a sync divergence, a recipient-file
    /// mismatch, a dirty `entries/` working tree, and so on.
    Conflict,
    /// The request itself was invalid: an unknown type or method, a
    /// mutually exclusive combination, a name that can't be used.
    Usage,
    /// A query resolved to no entry, or a name to no vault.
    NotFound,
    /// A query resolved to more than one candidate and there was nobody to
    /// ask.
    Ambiguous,
    /// An unlock failed, or a remote refused access: a wrong passphrase, no
    /// local identity for this device, an expired auth token.
    LockedOrAuth,
    /// An unexpected error that fits none of the other kinds.
    Internal,
    /// A remote could not be reached at all: DNS failure, connection
    /// refused, a timeout. Deliberately not `Conflict`: nothing about
    /// either side's state is wrong, so the same request is worth retrying
    /// unchanged once the network is back.
    Unreachable,
}

impl ErrorKind {
    /// Every kind, in a fixed order.
    pub const ALL: [ErrorKind; 7] = [
        ErrorKind::Conflict,
        ErrorKind::Usage,
        ErrorKind::NotFound,
        ErrorKind::Ambiguous,
        ErrorKind::LockedOrAuth,
        ErrorKind::Internal,
        ErrorKind::Unreachable,
    ];
}

/// What the person can do next about an error or a warning: an action, as
/// data. The library never spells it as a command line; the frontend does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Remedy {
    /// Sync the vault with its remote, resolving what diverged.
    Sync,
    /// Run the sync again: some conflicts were left unresolved.
    SyncAgain,
    /// Check the vault's two recipient files against each other.
    RecipientVerify,
    /// Ask another member whether the vault's key changed, before trusting
    /// anything in it.
    KeyContinuity,
    /// Rewrite `.age-recipients` from `.gage/config.toml`, reporting what
    /// it drops.
    RecipientRepair,
    /// Store a token for `host`: an existing one may have expired or been
    /// revoked.
    AuthLogin { host: String },
    /// Store `host`'s token again, or fix the token file's permissions.
    AuthLoginAgain { host: String },
    /// Store `vault`'s own token for `host` again: the one it has was
    /// refused, or others can read it. The host's token isn't tried in its
    /// place (ADR-0088).
    AuthLoginVault { vault: String, host: String },
    /// Use the remote's HTTPS URL with a stored token instead.
    UseHttps,
    /// Forget the registration `name` and clone the vault again.
    ReRegister { name: String },
    /// Ask to join the vault from this device, or enroll with the
    /// recovery key.
    EnrollOrRecover,
    /// Configure a remote for the vault.
    SetRemote,
    /// Forget `vault` here, clone it again, then ask to join it.
    Reclone { vault: String },
    /// Ask to join the vault again. A remote that refused access says
    /// [`Remedy::AuthLogin`] instead (ADR-0079).
    EnrollAgain,
    /// Push what was committed locally.
    Push,
    /// Ask again, allowing a duplicate title.
    Force,
    /// Choose another device name.
    ChooseDevice,
    /// Approve under another device name.
    ApproveWithDevice,
    /// Name the vault explicitly; `plain` when the given one had to be a
    /// plain name.
    PassName { plain: bool },
    /// Run where someone can answer, or pre-approve the answer.
    Yes,
    /// Use a key of the vault's own kind: the one given is `found`, and
    /// the vault holds `expected` keys (ADR-0087).
    WrongKeyKind {
        expected: crate::crypto::KeyKind,
        found: crate::crypto::KeyKind,
    },
}

impl Remedy {
    /// Whether this is what gets a refusing remote to let this device in:
    /// a token to store, a token file to fix, an HTTPS URL to use.
    pub fn fixes_remote_access(&self) -> bool {
        matches!(
            self,
            Remedy::AuthLogin { .. }
                | Remedy::AuthLoginAgain { .. }
                | Remedy::AuthLoginVault { .. }
                | Remedy::UseHttps
        )
    }

    /// The remedy for a failure that wraps `cause` and would advise `own`:
    /// `own`, falling back to `cause`'s, unless `cause`'s fixes remote
    /// access. That one is never shadowed: retrying, pushing or enrolling
    /// again with the same credentials is refused again, and a frontend
    /// recognizes a refusal by its remedy whatever operation hit it
    /// (ADR-0079).
    pub(crate) fn unless_access(cause: Option<Remedy>, own: Option<Remedy>) -> Option<Remedy> {
        match cause {
            Some(cause) if cause.fixes_remote_access() => Some(cause),
            cause => own.or(cause),
        }
    }
}

/// An error that knows its [`ErrorKind`], and the [`Remedy`] for it if
/// there is one. An error that wraps another passes both through, unless
/// it knows better.
pub trait HasKind {
    fn kind(&self) -> ErrorKind;

    fn remedy(&self) -> Option<Remedy> {
        None
    }
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
