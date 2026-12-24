#![allow(dead_code)]

use restaurant_pos_lib::db::{self, ProfileInput, ShopProfile};
use rusqlite::Connection;

pub const GSTIN: &str = "27AAPFU0939F1ZV";

pub fn profile_input() -> ProfileInput {
    ProfileInput {
        legal_name: "Udupi Foods LLP".into(),
        trade_name: "Udupi Corner".into(),
        address: "12 MG Road, Pune 411001".into(),
        state_code: Some("27".into()),
        phone: "020 2555 0101".into(),
        gstin: Some(GSTIN.into()),
        fssai_number: "11521998000123".into(),
        sac_code: String::new(),
        header_text: String::new(),
        footer_text: "Thank you, visit again".into(),
    }
}

/// Saves a profile complete enough for any registration type.
pub fn save_profile(conn: &Connection, now: &str) -> ShopProfile {
    db::save_profile(conn, &profile_input(), now).unwrap()
}
