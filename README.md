# Restaurent POS

A Windows desktop point-of-sale app for restaurants. It runs entirely on the
restaurant's own computer and keeps its data in a local SQLite database.

## Requirements

- Windows 10 or 11
- [Node.js](https://nodejs.org/) (tested with 22)
- [Rust](https://rustup.rs/)
- Microsoft C++ Build Tools and the WebView2 runtime, which Tauri needs on Windows

## Start the app for testing

Open PowerShell in the project folder:

```powershell
cd D:\workspace\restaurant_pos
```

The first time, or after dependencies change, install the packages:

```powershell
npm install
```

Then start the app:

```powershell
npm run tauri dev
```

This starts the frontend dev server on port 1420, builds the Rust backend and
opens the Restaurent POS window. The first build can take several minutes.

Use the POS window for testing. Opening `http://localhost:1420` in a browser
shows "Database unavailable" because the browser has no connection to the
backend.

Frontend changes reload in the open window. Changes under `src-tauri` rebuild
and restart the app. Close the POS window or press `Ctrl+C` in the terminal to
stop it.

If PowerShell cannot find `cargo`, add Rust to the path for that terminal and
start the app again:

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
```

## Run the automated tests

```powershell
cd src-tauri
cargo test
```

To run one test file:

```powershell
cargo test --test backup
```

To check that the frontend builds, run this from the project folder:

```powershell
npm run build
```

## Build an installer

```powershell
npm run tauri build
```

The installers are written to `src-tauri\target\release\bundle\`.

## Where data is stored

The app keeps its data in `%APPDATA%\com.restaurantpos.desktop\`:

| File | Contents |
| --- | --- |
| `restaurant_pos.sqlite3` | The restaurant database |
| `backup.json` | Backup settings and history for this computer |
| `backups\` | Default backup folder |
| `license.key` | The subscription key, once one is installed |
| `activation.json` | Trial and subscription dates for this computer |

The backup key and aggregator API keys are kept in Windows Credential Manager.

To start over with an empty restaurant, close the app and rename that folder.

## First-time setup

1. Choose **Start fresh** on the welcome screen.
2. In **Settings**, fill in the business profile and choose a GST price mode.
3. Add categories and items on the **Menu** tab, and tables on the **Floor** tab.
4. Set up backups under **Settings → Backup & restore**.

## Features to try

- **Printing:** In Settings, choose a printer and turn on silent printing or
  direct thermal (ESC/POS) printing. You can also add a logo, a UPI ID and
  kitchen stations. Assign stations to categories on the Menu tab.
- **Bill before payment:** On an open order, use **Print bill for table** to
  print the bill and carry it to the customer. The order stays open until you
  take payment and finalize it.
- **Staff:** Create an owner under Settings → Staff to turn on PIN sign-in.
- **Tablet orders:** On the Aggregators tab, turn on the tablet link. Open the
  address shown there on a phone or tablet on the same Wi-Fi and enter the
  pairing code. The default port is 17840.
- **Live aggregator feed:** See `docs/aggregator-feed.md`.
- **Subscriptions and supplier recovery:** See `docs/vendor.md`.

## Project layout

- `src/` – the user interface (JavaScript, built with Vite)
- `src-tauri/src/` – the Rust backend
- `src-tauri/src/db/` – database schema and business logic
- `src-tauri/src/backup/` – encrypted backup and restore
- `src-tauri/tests/` – backend integration tests
- `src-tauri/shared/` – subscription key and backup file formats
- `docs/` – backlog and setup notes

## Development notes

- Money is stored as whole paise.
- Timestamps use India time (`YYYY-MM-DDTHH:MM:SS`).
- Add database changes as a new migration in `src-tauri/src/db/schema.rs`.
  Don't edit a migration that has already been released.
- When adding a backend command, register it in `src-tauri/src/lib.rs` and set
  who may use it in `src-tauri/src/access.rs`. Commands missing from
  `access.rs` are limited to owners.
- Work happens on the `dev` branch.
