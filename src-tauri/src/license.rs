//! Trial, subscription and activation state on this computer.

use chrono::{Days, NaiveDate};
pub use rpos_shared::license::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const LICENSE_FILE_NAME: &str = "license.key";
pub const ACTIVATION_FILE_NAME: &str = "activation.json";

pub const TRIAL_DAYS: u64 = 7;
/// Modules a new install can use during the free trial.
pub const TRIAL_MODULES: [Module; 2] = [Module::Floor, Module::Printing];
/// Modules that keep working for a few days after a subscription ends.
pub const GRACE_MODULES: [Module; 2] = [Module::Floor, Module::Printing];

/// The public keys built into this app.
pub fn vendor_keys() -> VendorKeys {
    serde_json::from_str(include_str!("../vendor-keys.json")).unwrap_or_else(|_| VendorKeys {
        // A damaged key file must not unlock every module.
        license_public_key: "invalid".into(),
        backup_public_key: String::new(),
    })
}

fn add_days(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_add_days(Days::new(days)).unwrap_or(date)
}

#[cfg(windows)]
fn machine_seed() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide("SOFTWARE\\Microsoft\\Cryptography");
    let value = wide("MachineGuid");
    let mut buffer = [0u16; 128];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: the strings are NUL-terminated and `size` is the buffer length in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    let seed = String::from_utf16_lossy(&buffer[..len]);
    (!seed.trim().is_empty()).then_some(seed)
}

#[cfg(not(windows))]
fn machine_seed() -> Option<String> {
    fs::read_to_string("/etc/machine-id").ok().filter(|s| !s.trim().is_empty())
}

/// What this computer remembers about its trial and subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activation {
    pub trial_started_on: String,
    /// The latest date this computer has seen.
    pub last_seen: String,
    /// Set once a subscription is installed; the trial is then over.
    #[serde(default)]
    pub restaurant_id: Option<String>,
    #[serde(default)]
    pub last_issued_at: Option<String>,
    /// Used only when Windows gives no machine ID.
    #[serde(default)]
    pub fallback_seed: Option<String>,
}

impl Activation {
    pub fn new(today: NaiveDate) -> Self {
        Activation {
            trial_started_on: format_date(today),
            last_seen: format_date(today),
            restaurant_id: None,
            last_issued_at: None,
            fallback_seed: None,
        }
    }

    fn valid(&self) -> bool {
        parse_date(&self.trial_started_on).is_some() && parse_date(&self.last_seen).is_some()
    }

    /// Combines two copies, keeping the stricter values.
    pub fn merge(self, other: Activation) -> Activation {
        let (newer, older) = if other.last_issued_at > self.last_issued_at { (other, self) } else { (self, other) };
        Activation {
            trial_started_on: newer.trial_started_on.clone().min(older.trial_started_on),
            last_seen: if newer.last_issued_at > older.last_issued_at {
                newer.last_seen
            } else {
                newer.last_seen.max(older.last_seen)
            },
            restaurant_id: newer.restaurant_id.or(older.restaurant_id),
            last_issued_at: newer.last_issued_at,
            fallback_seed: newer.fallback_seed.or(older.fallback_seed),
        }
    }

    pub fn effective_today(&self, clock: NaiveDate) -> NaiveDate {
        parse_date(&self.last_seen).map_or(clock, |seen| seen.max(clock))
    }

    /// Records `clock` if it is later than anything seen. Returns whether
    /// anything changed.
    pub fn observe(&mut self, clock: NaiveDate) -> bool {
        let date = format_date(clock);
        if date > self.last_seen {
            self.last_seen = date;
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// A development build without a vendor key.
    Open,
    Trial,
    Active,
    Grace,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LicenseStatus {
    /// False when this build has no license key and every module is on.
    pub enforced: bool,
    pub phase: Phase,
    pub modules: Vec<Module>,
    pub license: Option<License>,
    pub error: Option<String>,
    pub computer_id: String,
    pub restaurant_id: Option<String>,
    /// Last day of the trial or subscription.
    pub ends_on: Option<String>,
    /// Days after today until `ends_on`; 0 on the last day.
    pub days_left: Option<i64>,
    /// Last day of the grace period.
    pub grace_ends_on: Option<String>,
    pub warning: bool,
    pub clock_behind: bool,
}

impl LicenseStatus {
    pub fn open() -> Self {
        LicenseStatus {
            enforced: false,
            phase: Phase::Open,
            modules: Module::ALL.to_vec(),
            license: None,
            error: None,
            computer_id: String::new(),
            restaurant_id: None,
            ends_on: None,
            days_left: None,
            grace_ends_on: None,
            warning: false,
            clock_behind: false,
        }
    }

    pub fn has(&self, module: Module) -> bool {
        self.modules.contains(&module)
    }

    pub fn locked(&self) -> bool {
        self.phase == Phase::Locked
    }

    /// Staff sign-in stays on during the grace period.
    pub fn staff_login_allowed(&self) -> bool {
        match self.phase {
            Phase::Grace => self.license.as_ref().is_some_and(|l| l.modules.contains(&Module::Staff)),
            _ => self.has(Module::Staff),
        }
    }

    pub fn evaluate(
        keys: &VendorKeys,
        text: Option<&str>,
        activation: &Activation,
        computer_id: &str,
        clock: NaiveDate,
    ) -> Self {
        if !keys.enforced() {
            return LicenseStatus::open();
        }
        let mut today = activation.effective_today(clock);
        let mut status = LicenseStatus {
            enforced: true,
            phase: Phase::Locked,
            modules: Vec::new(),
            computer_id: computer_id.to_string(),
            restaurant_id: activation.restaurant_id.clone(),
            ..LicenseStatus::open()
        };
        let Some(public) = key_from_hex(&keys.license_public_key) else {
            status.error = Some("this build of the app has a damaged license key".into());
            return status;
        };

        match text {
            Some(text) => match check_for_computer(text, &public, activation, computer_id) {
                Ok(license) => {
                    today = today.max(license.issued_on());
                    let end = license.end();
                    let grace_end = add_days(end, GRACE_DAYS);
                    let left = (end - today).num_days();
                    status.ends_on = Some(license.expires_on.clone());
                    status.days_left = Some(left);
                    status.grace_ends_on = Some(format_date(grace_end));
                    status.restaurant_id = Some(license.restaurant_id.clone());
                    let granted = |allowed: &[Module]| -> Vec<Module> {
                        allowed.iter().copied().filter(|m| license.modules.contains(m)).collect()
                    };
                    if today <= end {
                        status.phase = Phase::Active;
                        status.modules = granted(&Module::ALL);
                        status.warning = left <= WARNING_DAYS;
                    } else if today <= grace_end {
                        status.phase = Phase::Grace;
                        status.modules = granted(&GRACE_MODULES);
                        status.warning = true;
                    } else {
                        status.error = Some(format!("Your subscription ended on {}.", display_date(end)));
                    }
                    status.license = Some(license);
                }
                Err(error) => status.error = Some(error),
            },
            None if activation.restaurant_id.is_some() => {
                status.error = Some("Enter your subscription key to continue.".into());
            }
            None => {
                let start = parse_date(&activation.trial_started_on).unwrap_or(today);
                let end = add_days(start, TRIAL_DAYS - 1);
                status.ends_on = Some(format_date(end));
                status.days_left = Some((end - today).num_days());
                if today <= end {
                    status.phase = Phase::Trial;
                    status.modules = TRIAL_MODULES.to_vec();
                    status.warning = true;
                } else {
                    status.error = Some("Your free trial has ended.".into());
                }
            }
        }
        status.clock_behind = (today - clock).num_days() > 1;
        status
    }
}

fn display_date(date: NaiveDate) -> String {
    date.format("%d-%m-%Y").to_string()
}

fn check_for_computer(
    text: &str,
    public: &[u8; 32],
    activation: &Activation,
    computer_id: &str,
) -> Result<License, String> {
    let license = verify_license(text, public)?;
    if !license.computers.iter().any(|c| c == computer_id) {
        return Err(format!(
            "this key is not for this computer. Send computer ID {computer_id} to your supplier"
        ));
    }
    if let Some(bound) = &activation.restaurant_id {
        if *bound != license.restaurant_id {
            return Err(format!("this computer is registered to restaurant ID {bound}"));
        }
    }
    Ok(license)
}

pub fn load_license(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(LICENSE_FILE_NAME)).ok().filter(|t| !t.trim().is_empty())
}

/// Validates a new key and updates `activation`. The caller saves both.
pub fn accept_license(
    keys: &VendorKeys,
    text: &str,
    activation: &mut Activation,
    computer_id: &str,
    clock: NaiveDate,
) -> Result<License, String> {
    let public = key_from_hex(&keys.license_public_key)
        .ok_or_else(|| "this build of the app does not use subscription keys".to_string())?;
    let license = check_for_computer(text, &public, activation, computer_id)?;
    let previous = activation.last_issued_at.as_deref();
    if previous.is_some_and(|p| license.issued_at.as_str() < p) {
        return Err("a newer subscription key is already installed on this computer".into());
    }
    // A freshly issued key also clears a clock that was once set too far ahead.
    let fresh = previous.is_none_or(|p| license.issued_at.as_str() > p);
    let today = if fresh { clock } else { activation.effective_today(clock) }.max(license.issued_on());
    if today > license.end() {
        return Err(format!("this subscription key expired on {}", display_date(license.end())));
    }
    activation.last_seen = format_date(today);
    activation.restaurant_id = Some(license.restaurant_id.clone());
    activation.last_issued_at = Some(license.issued_at.clone());
    Ok(license)
}

const CREDENTIAL_SERVICE: &str = "restaurant-pos-activation";

/// Holds the subscription state for the running app.
pub struct Licensing {
    keys: VendorKeys,
    dir: Option<PathBuf>,
    text: Option<String>,
    activation: Activation,
    computer_id: String,
    use_credential: bool,
    fixed_today: Option<NaiveDate>,
}

fn read_activation(text: &str) -> Option<Activation> {
    serde_json::from_str::<Activation>(text).ok().filter(Activation::valid)
}

fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, contents)?;
    fs::rename(&temp, path)
}

impl Licensing {
    pub fn start(dir: Option<&Path>) -> Self {
        let mut keys = vendor_keys();
        let mut dir = dir.map(Path::to_path_buf);
        let mut use_credential = true;
        let mut fixed_today = None;
        // Development builds can try subscriptions without touching real data.
        if cfg!(debug_assertions) {
            if let Ok(key) = std::env::var("RPOS_DEV_LICENSE_KEY") {
                keys.license_public_key = key;
                use_credential = false;
                dir = dir.map(|d| d.join("dev-license"));
                if let Some(d) = &dir {
                    let _ = fs::create_dir_all(d);
                }
                fixed_today = std::env::var("RPOS_DEV_TODAY").ok().and_then(|d| parse_date(&d));
            }
        }
        Licensing::load(keys, dir, use_credential, fixed_today)
    }

    fn load(keys: VendorKeys, dir: Option<PathBuf>, use_credential: bool, fixed_today: Option<NaiveDate>) -> Self {
        let clock = fixed_today.unwrap_or_else(clock_today);
        let mut licensing = Licensing {
            keys,
            dir,
            text: None,
            activation: Activation::new(clock),
            computer_id: String::new(),
            use_credential,
            fixed_today,
        };
        if !licensing.keys.enforced() {
            return licensing;
        }
        let file = licensing.dir.as_ref().map(|d| d.join(ACTIVATION_FILE_NAME));
        let from_file = file.as_ref().and_then(|f| fs::read_to_string(f).ok());
        let from_store = licensing.credential().and_then(|e| e.get_password().ok());
        let copies: Vec<Activation> =
            [&from_file, &from_store].into_iter().flatten().filter_map(|t| read_activation(t)).collect();
        let damaged = (from_file.is_some() || from_store.is_some()) && copies.is_empty();
        if let Some(merged) = copies.into_iter().reduce(Activation::merge) {
            licensing.activation = merged;
        } else if damaged {
            // Damaged state does not earn a new trial.
            licensing.activation.trial_started_on = "2000-01-01".into();
        }
        let seed = machine_seed().unwrap_or_else(|| {
            licensing
                .activation
                .fallback_seed
                .get_or_insert_with(|| {
                    let mut bytes = [0u8; 16];
                    let _ = getrandom::fill(&mut bytes);
                    key_to_hex(&bytes)
                })
                .clone()
        });
        licensing.computer_id = computer_id_from(&seed);
        licensing.text = licensing.dir.as_deref().and_then(load_license);
        licensing.activation.observe(clock);
        licensing.persist();
        licensing
    }

    fn credential(&self) -> Option<keyring::Entry> {
        if !self.use_credential {
            return None;
        }
        keyring::Entry::new(CREDENTIAL_SERVICE, "state").ok()
    }

    fn persist(&self) {
        let Ok(json) = serde_json::to_string(&self.activation) else { return };
        if let Some(dir) = &self.dir {
            let _ = write_atomic(&dir.join(ACTIVATION_FILE_NAME), &json);
        }
        if let Some(entry) = self.credential() {
            let _ = entry.set_password(&json);
        }
    }

    fn clock(&self) -> NaiveDate {
        self.fixed_today.unwrap_or_else(clock_today)
    }

    pub fn status(&mut self) -> LicenseStatus {
        if !self.keys.enforced() {
            return LicenseStatus::open();
        }
        let clock = self.clock();
        if self.activation.observe(clock) {
            self.persist();
        }
        LicenseStatus::evaluate(&self.keys, self.text.as_deref(), &self.activation, &self.computer_id, clock)
    }

    pub fn install(&mut self, text: &str) -> Result<LicenseStatus, String> {
        let dir = self.dir.clone().ok_or("cannot find the app data folder")?;
        let text = compact(text);
        let mut next = self.activation.clone();
        accept_license(&self.keys, &text, &mut next, &self.computer_id, self.clock())?;
        write_atomic(&dir.join(LICENSE_FILE_NAME), &text)
            .map_err(|e| format!("cannot save the subscription key: {e}"))?;
        self.text = Some(text);
        self.activation = next;
        self.persist();
        Ok(self.status())
    }
}

pub fn clock_today() -> NaiveDate {
    parse_date(&crate::time::now_kolkata()[..10]).expect("clock date")
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn windows_machine_id_is_readable() {
        let seed = super::machine_seed().expect("MachineGuid");
        assert!(super::normalize_computer_id(&super::computer_id_from(&seed)).is_some());
    }

    #[test]
    fn activation_survives_a_restart() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("rpos-licensing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let secret = [3u8; 32];
        let keys = VendorKeys::from_secrets(&secret, &secret);
        let load = |d: &str| Licensing::load(keys.clone(), Some(dir.clone()), false, parse_date(d));
        let mut first = load("2026-12-27");
        let trial = first.status();
        assert_eq!(trial.phase, Phase::Trial);
        assert_eq!(load("2027-01-10").status().phase, Phase::Locked);
        assert_eq!(load("2026-12-28").status().phase, Phase::Locked);

        let key = issue_license(
            &License {
                restaurant_id: "R-0001".into(),
                restaurant: "Demo".into(),
                computers: vec![trial.computer_id.clone()],
                modules: Module::ALL.to_vec(),
                issued_at: "2027-01-10T10:00:00".into(),
                starts_on: "2027-01-10".into(),
                expires_on: "2027-02-09".into(),
            },
            &secret,
        )
        .unwrap();
        first = load("2027-01-10");
        assert_eq!(first.install(&format!(" {key}\n")).unwrap().phase, Phase::Active);
        assert_eq!(load("2027-02-11").status().phase, Phase::Grace);
        fs::remove_file(dir.join(LICENSE_FILE_NAME)).unwrap();
        assert!(load("2027-02-11").status().locked());
        let _ = fs::remove_dir_all(&dir);
    }
}
