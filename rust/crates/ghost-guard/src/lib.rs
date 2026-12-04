//! ghost-guard — the Ghost control plane's deterministic guard.
//!
//! The guard answers one question: may this tool call proceed?
//! It is a pure function of its inputs — no I/O, no wall clock
//! (time arrives as a parameter), no ambient state — so every
//! decision is reproducible from the audit log.
//!
//! Contract (SPEC.md §4.3):
//! - OBSERVE-class calls are always permitted; observation is
//!   read-only by adapter construction, not by guard trust.
//! - ACTION-class calls are permitted by exactly two bases: a
//!   valid operator approval bound to the action's digest, or
//!   an autonomy window (Owner-flipped, out-of-band) whose
//!   scope covers the action and whose time window contains
//!   `now`.
//! - An unverifiable autonomy-switch state refuses every
//!   action, before any other check: fail-closed.

#![forbid(unsafe_code)]

use std::fmt;

/// Maximum number of (service, action class) pairs in one
/// autonomy window.
pub const AUTONOMY_SCOPES_MAX: usize = 32;

/// Maximum byte length of an action identifier.
pub const ACTION_ID_BYTES_MAX: usize = 64;

/// Maximum approval lifetime in seconds (15 minutes).
pub const APPROVAL_TTL_SECONDS_MAX: u64 = 900;

/// Maximum autonomy window length in seconds (24 hours).
pub const AUTONOMY_WINDOW_SECONDS_MAX: u64 = 86_400;

/// A service the control plane can manage. The set is closed:
/// a new service joins the census and this enum in the same
/// change.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ServiceId {
    /// The host itself (systemd units, certificates, the daemon).
    Host,
    /// Dovecot — stage 2.
    Dovecot,
    /// Postfix — stage 4.
    Postfix,
    /// Rspamd — stage 3.
    Rspamd,
    /// ClamAV.
    Clamav,
    /// Prosody (XMPP).
    Prosody,
    /// Nginx web edge.
    Nginx,
    /// MariaDB data plane.
    MariaDb,
    /// Redis (rspamd state).
    Redis,
    /// Kresd local resolver.
    Kresd,
}

/// The class of a consequential action. The guard scopes
/// approvals and autonomy windows by (service, action class).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ActionClass {
    /// Start, stop, restart of a service unit.
    ServiceLifecycle,
    /// Mail queue operations (flush, hold, delete).
    QueueAdmin,
    /// Configuration change or reload.
    ConfigChange,
    /// Spam/ham learning operations.
    LearningAdmin,
    /// Certificate and key operations.
    CertAdmin,
    /// Account administration.
    AccountAdmin,
}

/// Whether a tool call observes or acts. Mirrors the MCP
/// taxonomy in ghost-api.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolClass {
    /// Read-only observation.
    Observe,
    /// Consequential action.
    Action,
}

/// A validated action identifier (bounded, non-empty).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionId(String);

impl ActionId {
    /// Builds an action id from an untrusted string.
    ///
    /// # Errors
    /// Returns [`GuardError::ActionIdEmpty`] for an empty id and
    /// [`GuardError::ActionIdTooLong`] past
    /// [`ACTION_ID_BYTES_MAX`] bytes.
    pub fn new(raw: &str) -> Result<Self, GuardError> {
        if raw.is_empty() {
            return Err(GuardError::ActionIdEmpty);
        }
        if raw.len() > ACTION_ID_BYTES_MAX {
            return Err(GuardError::ActionIdTooLong {
                bytes: raw.len(),
                max: ACTION_ID_BYTES_MAX,
            });
        }
        Ok(Self(raw.to_owned()))
    }

    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One concrete action an agent wants to perform. `digest` is
/// the SHA-256 of the canonical action (service, class, tool,
/// canonical parameters), computed by the caller; the guard
/// treats it as opaque and only compares equality.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionRequest {
    /// Service the action targets.
    pub service: ServiceId,
    /// Action class for scoping.
    pub class: ActionClass,
    /// Tool-level action identifier.
    pub action: ActionId,
    /// Canonical action digest an approval must match.
    pub digest: [u8; 32],
    /// Whether this action may ever be permitted by an
    /// autonomy window. Operator approval is unaffected.
    /// SPEC.md §7 excludes `ghost_mail_queue_delete` in v1:
    /// the daemon constructs its request with this `false`,
    /// so no window scope can cover it.
    pub autonomy_eligible: bool,
}

/// An operator approval, issued out-of-band (SPEC.md §6) and
/// bound to one action digest and a short validity window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Approval {
    /// Digest of the approved action.
    pub digest: [u8; 32],
    /// Issue time, unix seconds.
    pub issued_unix: u64,
    /// Expiry time, unix seconds (exclusive).
    pub expires_unix: u64,
}

impl Approval {
    /// Builds an approval, validating its window.
    ///
    /// # Errors
    /// Returns [`GuardError::ApprovalWindowInvalid`] unless
    /// `issued_unix < expires_unix` and the span is at most
    /// [`APPROVAL_TTL_SECONDS_MAX`] seconds.
    pub fn new(digest: [u8; 32], issued_unix: u64, expires_unix: u64) -> Result<Self, GuardError> {
        if expires_unix <= issued_unix || expires_unix - issued_unix > APPROVAL_TTL_SECONDS_MAX {
            return Err(GuardError::ApprovalWindowInvalid {
                issued_unix,
                expires_unix,
            });
        }
        Ok(Self {
            digest,
            issued_unix,
            expires_unix,
        })
    }
}

/// One (service, action class) pair an autonomy window covers.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Scope {
    /// Service in scope.
    pub service: ServiceId,
    /// Action class in scope.
    pub class: ActionClass,
}

/// An autonomy window as read from the Owner's switch file
/// (SPEC.md §7): a bounded scope set and a bounded time
/// window, with a generation counter the audit log records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutonomyWindow {
    scopes: Vec<Scope>,
    not_before_unix: u64,
    expires_unix: u64,
    generation: u64,
}

impl AutonomyWindow {
    /// Builds a window, validating its bounds.
    ///
    /// # Errors
    /// Returns [`GuardError::AutonomyScopesTooMany`] past
    /// [`AUTONOMY_SCOPES_MAX`] scopes and
    /// [`GuardError::AutonomyWindowInvalid`] unless
    /// `not_before_unix < expires_unix` with a span of at most
    /// [`AUTONOMY_WINDOW_SECONDS_MAX`] seconds.
    pub fn new(
        scopes: Vec<Scope>,
        not_before_unix: u64,
        expires_unix: u64,
        generation: u64,
    ) -> Result<Self, GuardError> {
        if scopes.len() > AUTONOMY_SCOPES_MAX {
            return Err(GuardError::AutonomyScopesTooMany {
                count: scopes.len(),
                max: AUTONOMY_SCOPES_MAX,
            });
        }
        if expires_unix <= not_before_unix
            || expires_unix - not_before_unix > AUTONOMY_WINDOW_SECONDS_MAX
        {
            return Err(GuardError::AutonomyWindowInvalid {
                not_before_unix,
                expires_unix,
            });
        }
        Ok(Self {
            scopes,
            not_before_unix,
            expires_unix,
            generation,
        })
    }

    /// Window start, unix seconds (inclusive).
    #[must_use]
    pub fn not_before_unix(&self) -> u64 {
        self.not_before_unix
    }

    /// Window end, unix seconds (exclusive).
    #[must_use]
    pub fn expires_unix(&self) -> u64 {
        self.expires_unix
    }

    /// The switch generation this window was read from.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the window covers (service, action class).
    #[must_use]
    pub fn covers(&self, service: ServiceId, class: ActionClass) -> bool {
        self.scopes
            .iter()
            .any(|s| s.service == service && s.class == class)
    }
}

/// The autonomy switch state as the daemon read it for this
/// decision. The daemon re-reads the switch on every action
/// decision; it never caches state across decisions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SwitchState {
    /// No switch file: autonomy off.
    Off,
    /// Switch file present and verified: autonomy on.
    On(AutonomyWindow),
    /// Switch file present but unreadable, malformed, or
    /// failing its ownership checks. Fail-closed.
    Unverifiable,
}

/// Why a permitted call was permitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermitBasis {
    /// Observe-class call.
    ObserveClass,
    /// A valid operator approval.
    OperatorApproval,
    /// An in-scope, in-window autonomy permit.
    AutonomyWindow,
}

/// Why a call was refused. Each reason names the exact check
/// that failed, in decision-table order (SPEC.md §4.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefusalReason {
    /// No approval and autonomy off.
    ApprovalMissing,
    /// Approval digest does not match the action digest.
    ApprovalMismatch,
    /// Approval presented before its issue time.
    ApprovalNotYetValid,
    /// Approval presented at or after its expiry.
    ApprovalExpired,
    /// Autonomy window not yet open.
    AutonomyNotYetValid,
    /// Autonomy window expired.
    AutonomyExpired,
    /// Autonomy window does not cover this (service, class).
    AutonomyScopeMismatch,
    /// Switch state could not be verified. Fail-closed.
    SwitchUnverifiable,
}

/// The guard's decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// The call may proceed, on this basis.
    Permit {
        /// Basis recorded in the audit log.
        basis: PermitBasis,
    },
    /// The call must not proceed.
    Refuse {
        /// Reason recorded in the audit log.
        reason: RefusalReason,
    },
}

/// Decides whether a tool call may proceed.
///
/// Pure and deterministic: the same inputs always yield the
/// same decision. `now_unix` is the caller's clock reading in
/// unix seconds. The decision table is SPEC.md §4.3; row order
/// in this function is normative — the unverifiable-switch
/// refusal precedes every other action check.
#[must_use]
pub fn decide(
    class: ToolClass,
    request: &ActionRequest,
    approval: Option<&Approval>,
    switch: &SwitchState,
    now_unix: u64,
) -> Decision {
    if class == ToolClass::Observe {
        return Decision::Permit {
            basis: PermitBasis::ObserveClass,
        };
    }
    if matches!(switch, SwitchState::Unverifiable) {
        return Decision::Refuse {
            reason: RefusalReason::SwitchUnverifiable,
        };
    }
    if let Some(approval) = approval {
        if approval.digest != request.digest {
            return Decision::Refuse {
                reason: RefusalReason::ApprovalMismatch,
            };
        }
        if now_unix < approval.issued_unix {
            return Decision::Refuse {
                reason: RefusalReason::ApprovalNotYetValid,
            };
        }
        if now_unix >= approval.expires_unix {
            return Decision::Refuse {
                reason: RefusalReason::ApprovalExpired,
            };
        }
        return Decision::Permit {
            basis: PermitBasis::OperatorApproval,
        };
    }
    match switch {
        SwitchState::Off => Decision::Refuse {
            reason: RefusalReason::ApprovalMissing,
        },
        SwitchState::Unverifiable => Decision::Refuse {
            reason: RefusalReason::SwitchUnverifiable,
        },
        SwitchState::On(window) => {
            if now_unix < window.not_before_unix() {
                return Decision::Refuse {
                    reason: RefusalReason::AutonomyNotYetValid,
                };
            }
            if now_unix >= window.expires_unix() {
                return Decision::Refuse {
                    reason: RefusalReason::AutonomyExpired,
                };
            }
            if !window.covers(request.service, request.class) {
                return Decision::Refuse {
                    reason: RefusalReason::AutonomyScopeMismatch,
                };
            }
            if !request.autonomy_eligible {
                // SPEC.md §7: some actions are outside every
                // window's effective scope in v1, however the
                // window's scope list reads.
                return Decision::Refuse {
                    reason: RefusalReason::AutonomyScopeMismatch,
                };
            }
            Decision::Permit {
                basis: PermitBasis::AutonomyWindow,
            }
        }
    }
}

/// Construction failures for guard value types.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardError {
    /// Action id was empty.
    ActionIdEmpty,
    /// Action id exceeded its byte bound.
    ActionIdTooLong {
        /// Presented length in bytes.
        bytes: usize,
        /// Maximum length in bytes.
        max: usize,
    },
    /// Approval window empty, reversed, or over its TTL bound.
    ApprovalWindowInvalid {
        /// Presented issue time.
        issued_unix: u64,
        /// Presented expiry time.
        expires_unix: u64,
    },
    /// Autonomy window empty, reversed, or over its span bound.
    AutonomyWindowInvalid {
        /// Presented window start.
        not_before_unix: u64,
        /// Presented window end.
        expires_unix: u64,
    },
    /// Autonomy scope list exceeded its bound.
    AutonomyScopesTooMany {
        /// Presented scope count.
        count: usize,
        /// Maximum scope count.
        max: usize,
    },
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActionIdEmpty => write!(f, "action id is empty"),
            Self::ActionIdTooLong { bytes, max } => {
                write!(f, "action id is {bytes} bytes, max is {max}")
            }
            Self::ApprovalWindowInvalid {
                issued_unix,
                expires_unix,
            } => write!(
                f,
                "approval window [{issued_unix}, {expires_unix}) is invalid"
            ),
            Self::AutonomyWindowInvalid {
                not_before_unix,
                expires_unix,
            } => write!(
                f,
                "autonomy window [{not_before_unix}, {expires_unix}) is invalid"
            ),
            Self::AutonomyScopesTooMany { count, max } => {
                write!(f, "autonomy window has {count} scopes, max is {max}")
            }
        }
    }
}

impl std::error::Error for GuardError {}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;

    fn request() -> ActionRequest {
        ActionRequest {
            service: ServiceId::Postfix,
            class: ActionClass::QueueAdmin,
            action: ActionId::new("mail_queue_flush").unwrap(),
            digest: [7u8; 32],
            autonomy_eligible: true,
        }
    }

    fn ineligible_request() -> ActionRequest {
        ActionRequest {
            service: ServiceId::Postfix,
            class: ActionClass::QueueAdmin,
            action: ActionId::new("ghost_mail_queue_delete").unwrap(),
            digest: [8u8; 32],
            autonomy_eligible: false,
        }
    }

    fn approval(issued_unix: u64, expires_unix: u64) -> Approval {
        Approval::new([7u8; 32], issued_unix, expires_unix).unwrap()
    }

    fn window(not_before: u64, expires: u64) -> AutonomyWindow {
        AutonomyWindow::new(
            vec![Scope {
                service: ServiceId::Postfix,
                class: ActionClass::QueueAdmin,
            }],
            not_before,
            expires,
            1,
        )
        .unwrap()
    }

    // --- Planted controls (SPEC.md §4.4) ---

    #[test]
    fn control_action_without_approval_refused() {
        let d = decide(ToolClass::Action, &request(), None, &SwitchState::Off, NOW);
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::ApprovalMissing
            }
        );
    }

    #[test]
    fn control_action_under_expired_autonomy_refused() {
        let switch = SwitchState::On(window(NOW - 7200, NOW - 3600));
        let d = decide(ToolClass::Action, &request(), None, &switch, NOW);
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::AutonomyExpired
            }
        );
    }

    #[test]
    fn control_action_with_unverifiable_switch_refused() {
        let d = decide(
            ToolClass::Action,
            &request(),
            None,
            &SwitchState::Unverifiable,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::SwitchUnverifiable
            }
        );
    }

    #[test]
    fn control_observe_permitted_without_approval() {
        for switch in [
            SwitchState::Off,
            SwitchState::On(window(NOW - 60, NOW + 60)),
            SwitchState::Unverifiable,
        ] {
            let d = decide(ToolClass::Observe, &request(), None, &switch, NOW);
            assert_eq!(
                d,
                Decision::Permit {
                    basis: PermitBasis::ObserveClass
                }
            );
        }
    }

    // --- Approval path ---

    #[test]
    fn action_with_valid_approval_permitted() {
        let appr = approval(NOW - 60, NOW + 60);
        let d = decide(
            ToolClass::Action,
            &request(),
            Some(&appr),
            &SwitchState::Off,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Permit {
                basis: PermitBasis::OperatorApproval
            }
        );
    }

    #[test]
    fn action_with_mismatched_approval_refused() {
        let appr = Approval::new([9u8; 32], NOW - 60, NOW + 60).unwrap();
        let d = decide(
            ToolClass::Action,
            &request(),
            Some(&appr),
            &SwitchState::Off,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::ApprovalMismatch
            }
        );
    }

    #[test]
    fn action_with_expired_approval_refused() {
        let appr = approval(NOW - 600, NOW - 60);
        let d = decide(
            ToolClass::Action,
            &request(),
            Some(&appr),
            &SwitchState::Off,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::ApprovalExpired
            }
        );
    }

    #[test]
    fn unverifiable_switch_refuses_even_with_approval() {
        // Fail-closed precedence: decision-table row 1.
        let appr = approval(NOW - 60, NOW + 60);
        let d = decide(
            ToolClass::Action,
            &request(),
            Some(&appr),
            &SwitchState::Unverifiable,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::SwitchUnverifiable
            }
        );
    }

    // --- Autonomy path ---

    #[test]
    fn action_in_autonomy_scope_permitted() {
        let switch = SwitchState::On(window(NOW - 60, NOW + 60));
        let d = decide(ToolClass::Action, &request(), None, &switch, NOW);
        assert_eq!(
            d,
            Decision::Permit {
                basis: PermitBasis::AutonomyWindow
            }
        );
    }

    #[test]
    fn control_autonomy_ineligible_action_refused_under_live_window() {
        // SPEC.md §7 planted control: an autonomy-ineligible
        // action (queue delete in v1) is refused even when a
        // live window covers its (service, class) pair — but
        // an operator approval for it still permits.
        let switch = SwitchState::On(window(NOW - 60, NOW + 60));
        let d = decide(ToolClass::Action, &ineligible_request(), None, &switch, NOW);
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::AutonomyScopeMismatch
            }
        );
        let appr = Approval::new([8u8; 32], NOW - 60, NOW + 60).unwrap();
        let d = decide(
            ToolClass::Action,
            &ineligible_request(),
            Some(&appr),
            &switch,
            NOW,
        );
        assert_eq!(
            d,
            Decision::Permit {
                basis: PermitBasis::OperatorApproval
            }
        );
    }

    #[test]
    fn action_outside_autonomy_scope_refused() {
        let switch = SwitchState::On(
            AutonomyWindow::new(
                vec![Scope {
                    service: ServiceId::Dovecot,
                    class: ActionClass::ServiceLifecycle,
                }],
                NOW - 60,
                NOW + 60,
                1,
            )
            .unwrap(),
        );
        let d = decide(ToolClass::Action, &request(), None, &switch, NOW);
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::AutonomyScopeMismatch
            }
        );
    }

    #[test]
    fn action_before_autonomy_window_refused() {
        let switch = SwitchState::On(window(NOW + 60, NOW + 3600));
        let d = decide(ToolClass::Action, &request(), None, &switch, NOW);
        assert_eq!(
            d,
            Decision::Refuse {
                reason: RefusalReason::AutonomyNotYetValid
            }
        );
    }

    // --- Construction bounds ---

    #[test]
    fn approval_ttl_bound_enforced() {
        assert!(Approval::new([0u8; 32], 0, APPROVAL_TTL_SECONDS_MAX).is_ok());
        assert!(Approval::new([0u8; 32], 0, APPROVAL_TTL_SECONDS_MAX + 1).is_err());
        assert!(Approval::new([0u8; 32], 10, 10).is_err());
    }

    #[test]
    fn autonomy_bounds_enforced() {
        let scopes: Vec<Scope> = (0..AUTONOMY_SCOPES_MAX + 1)
            .map(|_| Scope {
                service: ServiceId::Host,
                class: ActionClass::ServiceLifecycle,
            })
            .collect();
        assert!(AutonomyWindow::new(scopes, 0, 60, 1).is_err());
        assert!(AutonomyWindow::new(vec![], 0, AUTONOMY_WINDOW_SECONDS_MAX + 1, 1).is_err());
        assert!(AutonomyWindow::new(vec![], 10, 10, 1).is_err());
    }

    #[test]
    fn action_id_bounds_enforced() {
        assert!(ActionId::new("").is_err());
        assert!(ActionId::new(&"x".repeat(ACTION_ID_BYTES_MAX)).is_ok());
        assert!(ActionId::new(&"x".repeat(ACTION_ID_BYTES_MAX + 1)).is_err());
    }
}
