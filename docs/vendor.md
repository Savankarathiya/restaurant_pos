# Subscriptions and supplier recovery

## Public keys

`src-tauri/vendor-keys.json` holds the supplier's public keys.

- `license_public_key`: when empty, the app runs without subscriptions and
  every module is on. When set, restaurants need a subscription key.
- `backup_public_key`: when empty, supplier backup recovery is not offered.

Subscription keys are signed by the supplier and checked on the restaurant's
computer without internet. The key and backup formats are in
`src-tauri/shared/`.

## What the restaurant sees

| When | Behaviour |
| --- | --- |
| First install | 7-day free trial with floor service and printing |
| 15 days before expiry | A renewal warning is shown |
| 3 days after expiry | Only tables, takeaway, billing and printing work |
| After that | The app locks until a new key is entered. Data is kept |

The trial length and modules are constants at the top of
`src-tauri/src/license.rs`. A computer stays registered to the restaurant ID
it was first activated with. The app remembers the latest date it has seen, so
turning the clock back does not extend a subscription. A newly issued key
resets that record.

To try this during development without changing `vendor-keys.json`, set
`RPOS_DEV_LICENSE_KEY` to a public license key before `npm run tauri dev`.
`RPOS_DEV_TODAY=2027-01-31` simulates another date. Both work only in
development builds.

## Supplier backup recovery

Supplier recovery is off for every restaurant. An owner can turn it on under
Settings → Backup & restore with the backup password. Backups saved while it
is on can be rescued by the supplier if both the password and recovery key
are lost.
