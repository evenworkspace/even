# Managed policy (for IT administrators)

Even can be centrally configured in a managed fleet with a machine-wide policy
file. Deploy it with your MDM (Jamf/Kandji/Intune), GPO file push, or a
configuration-management tool. Settings apply to every user on the machine and
override the corresponding in-app user setting.

## Policy file location

| OS      | Path                                              |
|---------|---------------------------------------------------|
| Windows | `%PROGRAMDATA%\Even\policy.json` (`C:\ProgramData\Even\policy.json`) |
| macOS   | `/Library/Application Support/Even/policy.json`    |
| Linux   | `/etc/even/policy.json`                            |

The file must be readable by all users and writable only by an administrator
(root / SYSTEM). Even reads it once at launch; changes take effect on restart.

## Schema

All keys are optional. An absent file, or an absent key, means "unmanaged"
(the in-app default / user choice applies). Unknown keys are ignored.

```json
{
  "disable_update": false,
  "disable_telemetry": false,
  "disable_marketplace": false,
  "sync_disabled": false,
  "update_endpoint": null,
  "pinned_version": null
}
```

| Key                   | Type    | Effect |
|-----------------------|---------|--------|
| `disable_update`      | boolean | Turns off the in-app auto-updater entirely (background + manual check). Use when you deploy Even updates out-of-band. |
| `disable_telemetry`   | boolean | Disables anonymous usage telemetry fleet-wide, overriding the per-user consent toggle. |
| `disable_marketplace` | boolean | Disables the third-party skills marketplace (browse + install). |
| `sync_disabled`       | boolean | Disables E2E-encrypted settings sync: the engine never runs and the feature is hidden from Settings and the Cloud dialog. For fleets that forbid user preferences leaving the machine even as ciphertext (see `docs/settings-sync.md`). |
| `pinned_version`      | string  | Pins the app to an exact version: the updater only ever offers that version and never moves off it (up or down). Enforced. |
| `update_endpoint`     | string  | Overrides the update feed URL (internal mirror). Set via the release endpoints for now; a runtime policy override is a planned follow-up. |

## Example: lock down updates and marketplace, keep telemetry off

```json
{
  "disable_update": true,
  "disable_telemetry": true,
  "disable_marketplace": true
}
```

## Native policy stores (GPO / MDM)

The JSON file is the cross-platform baseline. On Windows and macOS you can also
use the native managed-policy store, which **overrides** the JSON file (the
GPO/MDM value wins), so you can push policy through your existing management
tooling without deploying a file.

### Windows — Group Policy registry

Set values under `HKLM\Software\Policies\Even` (deployable via GPO / an ADMX
template / Intune). Booleans are `REG_DWORD` (0/1), strings are `REG_SZ`:

| Registry value      | Type  | Maps to |
|---------------------|-------|---------|
| `DisableUpdate`     | DWORD | `disable_update` |
| `DisableTelemetry`  | DWORD | `disable_telemetry` |
| `DisableMarketplace`| DWORD | `disable_marketplace` |
| `SyncDisabled`      | DWORD | `sync_disabled` |
| `UpdateEndpoint`    | SZ    | `update_endpoint` |
| `PinnedVersion`     | SZ    | `pinned_version` |

```
reg add "HKLM\Software\Policies\Even" /v DisableUpdate /t REG_DWORD /d 1 /f
```

### macOS — Configuration Profile (MDM)

Push a managed-preferences payload for the domain **`io.tryeven.app`** via your
MDM (Jamf/Kandji/Intune). It lands at
`/Library/Managed Preferences/io.tryeven.app.plist`; Even reads it at launch.
Use the same snake_case keys as the JSON schema (`disable_update`,
`disable_telemetry`, `disable_marketplace`, `sync_disabled`,
`update_endpoint`, `pinned_version`).

## Notes

- Precedence: native store (registry / managed profile) > JSON file > in-app
  default. When any managed value is present, the app reports itself "managed by
  your organization" and disables the corresponding in-app controls.
- Linux uses the JSON file at `/etc/even/policy.json` as its native
  managed-config location (Chrome's pattern).
