//! GSTIN validation and GST state codes.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GstState {
    pub code: &'static str,
    pub name: &'static str,
}

const fn state(code: &'static str, name: &'static str) -> GstState {
    GstState { code, name }
}

/// GST state and union territory codes in current use.
pub const STATES: &[GstState] = &[
    state("01", "Jammu and Kashmir"),
    state("02", "Himachal Pradesh"),
    state("03", "Punjab"),
    state("04", "Chandigarh"),
    state("05", "Uttarakhand"),
    state("06", "Haryana"),
    state("07", "Delhi"),
    state("08", "Rajasthan"),
    state("09", "Uttar Pradesh"),
    state("10", "Bihar"),
    state("11", "Sikkim"),
    state("12", "Arunachal Pradesh"),
    state("13", "Nagaland"),
    state("14", "Manipur"),
    state("15", "Mizoram"),
    state("16", "Tripura"),
    state("17", "Meghalaya"),
    state("18", "Assam"),
    state("19", "West Bengal"),
    state("20", "Jharkhand"),
    state("21", "Odisha"),
    state("22", "Chhattisgarh"),
    state("23", "Madhya Pradesh"),
    state("24", "Gujarat"),
    state("26", "Dadra and Nagar Haveli and Daman and Diu"),
    state("27", "Maharashtra"),
    state("29", "Karnataka"),
    state("30", "Goa"),
    state("31", "Lakshadweep"),
    state("32", "Kerala"),
    state("33", "Tamil Nadu"),
    state("34", "Puducherry"),
    state("35", "Andaman and Nicobar Islands"),
    state("36", "Telangana"),
    state("37", "Andhra Pradesh"),
    state("38", "Ladakh"),
    state("97", "Other Territory"),
];

pub fn state_by_code(code: &str) -> Option<GstState> {
    STATES.iter().copied().find(|s| s.code == code)
}

const CHARSET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

fn check_char(first14: &[u8]) -> u8 {
    let sum: u32 = first14
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let value = CHARSET.iter().position(|&x| x == c).unwrap_or(0) as u32;
            let product = value * if i % 2 == 0 { 1 } else { 2 };
            product / 36 + product % 36
        })
        .sum();
    CHARSET[((36 - sum % 36) % 36) as usize]
}

/// Returns the normalized (trimmed, upper-case) GSTIN, or why it's invalid.
pub fn validate(input: &str) -> Result<String, String> {
    let gstin = input.trim().to_ascii_uppercase();
    let b = gstin.as_bytes();
    if b.len() != 15 {
        return Err(format!("GSTIN must be 15 characters (got {})", b.len()));
    }
    if state_by_code(&gstin[..2]).is_none() {
        return Err(format!("GSTIN starts with an unknown state code {:?}", &gstin[..2]));
    }
    let pan_ok = b[2..7].iter().all(u8::is_ascii_uppercase)
        && b[7..11].iter().all(u8::is_ascii_digit)
        && b[11].is_ascii_uppercase();
    if !pan_ok {
        return Err("characters 3 to 12 of a GSTIN must be a valid PAN".into());
    }
    if !(b[12].is_ascii_uppercase() || (b'1'..=b'9').contains(&b[12])) {
        return Err("character 13 of a GSTIN must be 1-9 or A-Z".into());
    }
    if !b[13].is_ascii_alphanumeric() || !b[14].is_ascii_alphanumeric() {
        return Err("GSTIN may only contain letters and digits".into());
    }
    if check_char(&b[..14]) != b[14] {
        return Err("GSTIN check digit does not match; please re-check the number".into());
    }
    Ok(gstin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_gstins() {
        assert_eq!(validate("27AAPFU0939F1ZV").unwrap(), "27AAPFU0939F1ZV");
        assert_eq!(validate(" 29aagcb7383j1z4 ").unwrap(), "29AAGCB7383J1Z4");
    }

    #[test]
    fn rejects_invalid_gstins() {
        assert!(validate("27AAPFU0939F1Z").is_err(), "too short");
        assert!(validate("27AAPFU0939F1ZW").is_err(), "wrong check digit");
        assert!(validate("99AAPFU0939F1ZV").is_err(), "unknown state");
        assert!(validate("2712PFU0939F1ZV").is_err(), "bad PAN");
        assert!(validate("27AAPFU0939F0ZV").is_err(), "entity code 0");
        assert!(validate("").is_err());
    }

    #[test]
    fn state_lookup() {
        assert_eq!(state_by_code("27").unwrap().name, "Maharashtra");
        assert!(state_by_code("28").is_none());
    }
}
