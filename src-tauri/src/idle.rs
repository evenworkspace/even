//! Even Memory scheduler gate (WP6): machine-level idle + power snapshot.
//!
//! The consolidation pipeline (design doc §3) is allowed to run only when the
//! machine is idle, and on battery-capable platforms only while plugged in.
//! This module is that gate. It is intentionally standalone — nothing in
//! `memory::` or `memory_capture` is touched; the orchestrator wires the gate
//! into the pipeline at merge.
//!
//! [`snapshot`] probes the OS once, best-effort:
//!
//! - macOS: native FFI through the ObjC helper `idle.m` (the same `.m`-file
//!   pattern as `input.rs`) — IOKit `HIDIdleTime` for input idle,
//!   `IOPSCopyPowerSourcesInfo` for AC/battery, CoreGraphics for display
//!   sleep. No subprocesses, so nothing to cache.
//! - Windows: `GetLastInputInfo` + `GetSystemPowerStatus` via the `windows`
//!   crate. Display sleep is not probed (best-effort `false`).
//! - Linux: conservative defaults (idle 0, on AC) — the gate can never
//!   observe idle on Linux, so consolidation simply never starts there.
//!
//! Every probe is fallible and every failure collapses to a conservative
//! value that refuses to run consolidation (never a panic).

use serde::Serialize;
use time::OffsetDateTime;

// ---------- snapshot ----------

/// One best-effort reading of the machine's idle/power state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct IdleSnapshot {
    /// Seconds since the last keyboard/mouse/touch input event. 0 when unknown
    /// (conservative: never report idle on a probe failure).
    pub input_idle_secs: u64,
    /// True when on AC (plugged-in) power. False when unknown, except on
    /// platforms with no power probe at all (Linux), where the idle source is
    /// also absent so the gate stays shut regardless.
    pub on_ac_power: bool,
    /// True when the display is asleep. Best-effort: false when unknown.
    pub display_asleep: bool,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::IdleSnapshot;

    // Implemented in idle.m (see build.rs). Each returns a sentinel on
    // failure: -1 means "unknown", which the callers map conservatively.
    extern "C" {
        fn even_input_idle_secs() -> i64;
        fn even_on_ac_power() -> i32;
        fn even_display_asleep() -> i32;
    }

    pub(super) fn snapshot() -> IdleSnapshot {
        let idle = unsafe { even_input_idle_secs() };
        let ac = unsafe { even_on_ac_power() };
        let asleep = unsafe { even_display_asleep() };
        IdleSnapshot {
            // -1 (unknown) → 0: never treat a failed probe as "idle".
            input_idle_secs: idle.max(0) as u64,
            // -1 (unknown) → false: never treat a failed probe as "on AC".
            on_ac_power: ac > 0,
            display_asleep: asleep > 0,
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::IdleSnapshot;
    use std::mem::size_of;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    pub(super) fn snapshot() -> IdleSnapshot {
        let input_idle_secs = unsafe {
            let mut lii = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            // Non-zero BOOL = success (BOOL::as_bool); on failure fall back to
            // 0 (unknown) rather than panicking. wrapping_sub stays correct
            // across the ~49-day tick-counter wrap because input is read
            // seconds apart.
            if GetLastInputInfo(&mut lii).as_bool() {
                (GetTickCount().wrapping_sub(lii.dwTime) / 1000) as u64
            } else {
                0
            }
        };
        let on_ac_power = unsafe {
            let mut status = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut status).is_ok() {
                // ACLineStatus: 0 = battery, 1 = AC, 255 = unknown.
                status.ACLineStatus == 1
            } else {
                false
            }
        };
        IdleSnapshot {
            input_idle_secs,
            on_ac_power,
            display_asleep: false,
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::IdleSnapshot;

    pub(super) fn snapshot() -> IdleSnapshot {
        // Conservative defaults: no input-idle source and no power probe, so
        // the gate reports "not idle, on AC". Combined with the idle
        // threshold, consolidation never starts on this platform.
        IdleSnapshot {
            input_idle_secs: 0,
            on_ac_power: true,
            display_asleep: false,
        }
    }
}

/// Best-effort idle/power snapshot of the live machine. Never panics; every
/// probe failure collapses to a conservative value.
pub fn snapshot() -> IdleSnapshot {
    imp::snapshot()
}

// ---------- consolidation policy ----------

/// The gate a consolidation run must pass. Pure data; owned by the
/// orchestrator's pipeline settings once wired in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConsolidationPolicy {
    /// Minimum seconds of input idle before consolidation may start.
    pub min_input_idle_secs: u64,
    /// On battery-capable platforms, require AC (plugged-in) power. Set false
    /// to allow consolidation on battery.
    pub require_ac_on_battery_platforms: bool,
    /// Optional local-time hour windows, start-inclusive / end-exclusive.
    /// Wraps midnight, e.g. `(22, 6)` = 22:00–05:59. A window with
    /// `start == end` matches that single hour. Empty = any time.
    pub windows: Vec<(u8, u8)>,
}

impl Default for ConsolidationPolicy {
    fn default() -> Self {
        Self {
            min_input_idle_secs: 120,
            require_ac_on_battery_platforms: true,
            windows: Vec::new(),
        }
    }
}

/// Pure decision: would consolidation be allowed at `now_hour` (0–23, local)
/// given `snap`? All three conditions must hold.
pub fn consolidation_allowed(policy: &ConsolidationPolicy, now_hour: u8, snap: &IdleSnapshot) -> bool {
    let idle_ok = snap.input_idle_secs >= policy.min_input_idle_secs;
    let power_ok = snap.on_ac_power || !policy.require_ac_on_battery_platforms;
    let window_ok = policy.windows.is_empty()
        || policy
            .windows
            .iter()
            .any(|&(start, end)| hour_in_window(now_hour, start, end));
    idle_ok && power_ok && window_ok
}

/// `start == end` → that single hour; `start < end` → half-open `[start, end)`;
/// `start > end` → wraps midnight (`[start, 24) ∪ [0, end)`).
fn hour_in_window(hour: u8, start: u8, end: u8) -> bool {
    if start == end {
        hour == start
    } else if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

/// Convenience: live snapshot + current local hour evaluated against `policy`.
///
/// Part of the frozen WP6 API; the orchestrator wires this gate into the
/// pipeline at merge, so it is intentionally unreferenced until then.
#[allow(dead_code)]
pub fn consolidation_allowed_now(policy: &ConsolidationPolicy) -> bool {
    let snap = snapshot();
    consolidation_allowed(policy, local_hour(), &snap)
}

/// Current local wall-clock hour (0–23). Falls back to UTC when the local
/// offset is indeterminate (never panics). NOTE: `time` refuses to read the
/// local offset once the process is multithreaded, which a running Even always
/// is, so in production this is effectively UTC. Windows are unused by the
/// default policy; resolve this before exposing hour windows to users.
fn local_hour() -> u8 {
    OffsetDateTime::now_local()
        .map(|dt| dt.hour())
        .unwrap_or_else(|_| OffsetDateTime::now_utc().hour())
}

// ---------- Tauri command ----------

#[derive(Serialize)]
pub struct IdleStatus {
    pub snapshot: IdleSnapshot,
    /// Whether consolidation would run right now under the default policy.
    pub consolidation_allowed_now: bool,
}

#[tauri::command]
pub fn idle_status() -> IdleStatus {
    let policy = ConsolidationPolicy::default();
    let snap = snapshot();
    IdleStatus {
        consolidation_allowed_now: consolidation_allowed(&policy, local_hour(), &snap),
        snapshot: snap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(idle: u64, ac: bool) -> IdleSnapshot {
        IdleSnapshot {
            input_idle_secs: idle,
            on_ac_power: ac,
            display_asleep: false,
        }
    }

    #[test]
    fn default_policy_gates_on_idle_and_ac() {
        let p = ConsolidationPolicy::default();
        assert_eq!(p.min_input_idle_secs, 120);
        assert!(p.require_ac_on_battery_platforms);
        assert!(p.windows.is_empty());

        assert!(consolidation_allowed(&p, 12, &snap(120, true)), "at the minimum idle");
        assert!(consolidation_allowed(&p, 12, &snap(999_999, true)));
        assert!(!consolidation_allowed(&p, 12, &snap(119, true)), "one second under the minimum");
        assert!(!consolidation_allowed(&p, 12, &snap(0, true)), "no idle signal");
        assert!(!consolidation_allowed(&p, 12, &snap(500, false)), "idle but on battery");
    }

    #[test]
    fn battery_rule_is_skippable() {
        let p = ConsolidationPolicy {
            require_ac_on_battery_platforms: false,
            ..ConsolidationPolicy::default()
        };
        assert!(consolidation_allowed(&p, 12, &snap(200, false)), "battery ok when rule off");
        assert!(consolidation_allowed(&p, 12, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 12, &snap(119, false)), "idle threshold still applies");
    }

    #[test]
    fn non_wrapping_window_is_half_open() {
        let p = ConsolidationPolicy {
            windows: vec![(2, 6)],
            ..ConsolidationPolicy::default()
        };
        assert!(consolidation_allowed(&p, 2, &snap(200, true)), "start is inclusive");
        assert!(consolidation_allowed(&p, 5, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 1, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 6, &snap(200, true)), "end is exclusive");
        assert!(!consolidation_allowed(&p, 12, &snap(200, true)));
    }

    #[test]
    fn window_wrapping_midnight() {
        let p = ConsolidationPolicy {
            windows: vec![(22, 6)],
            ..ConsolidationPolicy::default()
        };
        for h in [22u8, 23, 0, 1, 5] {
            assert!(consolidation_allowed(&p, h, &snap(200, true)), "hour {h} inside 22:00–05:59");
        }
        for h in [21u8, 6, 12] {
            assert!(!consolidation_allowed(&p, h, &snap(200, true)), "hour {h} outside 22:00–05:59");
        }
    }

    #[test]
    fn single_hour_window_matches_start_equals_end() {
        let p = ConsolidationPolicy {
            windows: vec![(3, 3)],
            ..ConsolidationPolicy::default()
        };
        assert!(consolidation_allowed(&p, 3, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 2, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 4, &snap(200, true)));
    }

    #[test]
    fn multiple_windows_any_matches() {
        let p = ConsolidationPolicy {
            windows: vec![(1, 2), (13, 14)],
            ..ConsolidationPolicy::default()
        };
        assert!(consolidation_allowed(&p, 1, &snap(200, true)));
        assert!(consolidation_allowed(&p, 13, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 2, &snap(200, true)), "end is exclusive");
        assert!(!consolidation_allowed(&p, 12, &snap(200, true)));
        assert!(!consolidation_allowed(&p, 0, &snap(200, true)));
    }

    #[test]
    fn all_conditions_must_hold_together() {
        // (0,24) is a non-wrapping window covering every hour.
        let p = ConsolidationPolicy {
            windows: vec![(0, 24)],
            ..ConsolidationPolicy::default()
        };
        assert!(consolidation_allowed(&p, 23, &snap(300, true)));
        assert!(!consolidation_allowed(&p, 23, &snap(10, true)), "not idle enough");
        assert!(!consolidation_allowed(&p, 23, &snap(300, false)), "battery blocks the run");
        assert!(consolidation_allowed(&p, 3, &snap(300, true)));
    }

    #[test]
    fn local_hour_is_always_0_to_23() {
        let h = local_hour();
        assert!(h < 24, "hour {h} must be in 0..24");
    }

    /// Live-machine smoke test: probes the OS, so it is CI-unfriendly and
    /// skipped by default. Verifies snapshot() returns sane, non-panicking
    /// values (and not a units bug).
    #[test]
    #[ignore = "CI-unfriendly: probes the live machine"]
    fn platform_snapshot_is_sane() {
        let snap = snapshot();
        assert!(
            snap.input_idle_secs < 90 * 24 * 3600,
            "idle looks like a units bug: {}s",
            snap.input_idle_secs
        );
    }
}
