//! Which role and which licensed module each app command needs.

use crate::db::Role;
use crate::license::{LicenseStatus, Module, Phase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// `None` means the command works before anyone signs in.
    pub role: Option<Role>,
    pub module: Option<Module>,
}

const fn rule(role: Role, module: Option<Module>) -> Rule {
    Rule { role: Some(role), module }
}

/// Unknown commands need an owner, so a forgotten entry cannot open access.
pub fn rule_for(command: &str) -> Rule {
    use Module::*;
    use Role::*;
    match command {
        "db_status" | "access_status" | "staff_sign_in" | "staff_sign_out" | "staff_reset_owner_pin" => {
            Rule { role: None, module: None }
        }

        "get_settings" | "get_profile" | "list_states" | "list_payment_methods"
        | "list_menu_categories" | "list_menu_items" | "list_tables" | "open_takeaway"
        | "list_open_sessions" | "get_session" | "add_item_to_session" | "set_line_quantity"
        | "remove_line" | "preview_bill" | "finalize_bill" | "split_bill" | "cancel_session"
        | "list_bills" | "get_bill_detail" | "backup_status" | "is_fresh_install"
        | "pending_kot" | "list_kots" | "list_kitchen_stations" | "staff_change_own_pin" => {
            rule(Cashier, None)
        }

        "set_table_status" | "open_dine_in" | "move_session" | "merge_sessions"
        | "move_order_lines" => rule(Cashier, Some(Floor)),
        "add_table" | "update_table" => rule(Manager, Some(Floor)),

        "create_kot" | "reprint_kot" | "print_bill" | "preview_bill_print" | "record_bill_print"
        | "print_silent" | "print_escpos" | "preview_prebill" | "record_prebill" => {
            rule(Cashier, Some(Printing))
        }
        "list_printers" | "save_print_settings" | "get_logo" | "save_logo" | "print_escpos_test"
        | "add_kitchen_station" | "update_kitchen_station" | "set_category_station" => {
            rule(Manager, Some(Printing))
        }

        "list_aggregator_channels" | "receive_aggregator_order" | "set_aggregator_food_value"
        | "accept_aggregator_order" | "advance_aggregator_order" | "cancel_aggregator_order"
        | "list_aggregator_orders" | "aggregator_slip" | "list_aggregator_connections"
        | "check_aggregator_feed" => rule(Cashier, Some(Aggregators)),
        "set_aggregator_channel_enabled" | "add_aggregator_channel" | "aggregator_link_status"
        | "save_aggregator_link" | "new_aggregator_pairing_code" | "list_menu_mappings"
        | "save_menu_mapping" | "delete_menu_mapping" | "save_aggregator_connection" => {
            rule(Manager, Some(Aggregators))
        }

        "dashboard_periods" | "dashboard_report" | "export_dashboard_register" => {
            rule(Manager, Some(Dashboard))
        }

        "add_menu_category" | "rename_menu_category" | "add_menu_item" | "update_menu_item"
        | "save_operation_settings" | "backup_now" => rule(Manager, None),

        "list_staff" | "add_staff" | "update_staff" | "set_staff_pin" | "set_staff_login" => {
            rule(Owner, Some(Staff))
        }

        _ => rule(Owner, None),
    }
}

/// Tables, orders, bills and printing during the days after expiry.
fn grace_allows(command: &str) -> bool {
    let rule = rule_for(command);
    match rule.role {
        None => true,
        Some(Role::Cashier) => matches!(rule.module, None | Some(Module::Floor) | Some(Module::Printing)),
        Some(_) => false,
    }
}

/// `signed_in` is the role of whoever is using the app; with sign-in off
/// that is the owner.
pub fn check(command: &str, license: &LicenseStatus, signed_in: Option<Role>) -> Result<(), String> {
    match license.phase {
        Phase::Locked => {
            return match command {
                "db_status" | "access_status" | "install_license" => Ok(()),
                _ => Err("the subscription has ended; enter a new subscription key".into()),
            };
        }
        Phase::Grace => {
            if command == "install_license" {
                return Ok(());
            }
            if !grace_allows(command) {
                return Err("renew the subscription to use this".into());
            }
        }
        _ => {}
    }
    let rule = rule_for(command);
    if let Some(needed) = rule.role {
        let Some(role) = signed_in else {
            return Err("sign in first".into());
        };
        if role < needed {
            return Err(match needed {
                Role::Owner => "only an owner can do this".into(),
                _ => "only a manager or owner can do this".into(),
            });
        }
    }
    if let Some(module) = rule.module {
        if !license.has(module) {
            return Err(format!("{} is not included in this license", module.label()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> LicenseStatus {
        LicenseStatus::open()
    }

    #[test]
    fn restore_and_backup_settings_are_for_owners() {
        for command in ["restore_prepare", "restore_execute", "backup_save_options", "backup_set_up",
            "backup_change_password", "backup_set_vendor_recovery", "install_license"]
        {
            assert!(check(command, &all(), Some(Role::Manager)).is_err(), "{command}");
            assert!(check(command, &all(), Some(Role::Owner)).is_ok(), "{command}");
        }
    }

    #[test]
    fn cashiers_can_sell_but_not_manage() {
        assert!(check("finalize_bill", &all(), Some(Role::Cashier)).is_ok());
        assert!(check("update_menu_item", &all(), Some(Role::Cashier)).is_err());
        assert!(check("dashboard_report", &all(), Some(Role::Cashier)).is_err());
        assert!(check("dashboard_report", &all(), Some(Role::Manager)).is_ok());
        assert!(check("finalize_bill", &all(), None).is_err());
        assert!(check("staff_sign_in", &all(), None).is_ok());
    }

    #[test]
    fn unlicensed_modules_are_refused() {
        let core = LicenseStatus { enforced: true, phase: Phase::Active, modules: vec![], ..all() };
        assert!(check("open_takeaway", &core, Some(Role::Owner)).is_ok());
        assert!(check("open_dine_in", &core, Some(Role::Owner)).is_err());
        assert!(check("print_escpos", &core, Some(Role::Owner)).is_err());
    }

    #[test]
    fn grace_keeps_service_and_lock_keeps_only_activation() {
        let grace = LicenseStatus {
            enforced: true,
            phase: Phase::Grace,
            modules: vec![Module::Floor, Module::Printing],
            ..all()
        };
        for command in ["open_dine_in", "open_takeaway", "finalize_bill", "print_escpos", "create_kot", "list_bills"] {
            assert!(check(command, &grace, Some(Role::Cashier)).is_ok(), "{command}");
        }
        for command in ["update_menu_item", "add_table", "save_gst_settings", "dashboard_report", "backup_now", "restore_execute"] {
            assert!(check(command, &grace, Some(Role::Owner)).is_err(), "{command}");
        }
        assert!(check("install_license", &grace, None).is_ok());

        let locked = LicenseStatus { enforced: true, phase: Phase::Locked, modules: vec![], ..all() };
        assert!(check("finalize_bill", &locked, Some(Role::Owner)).is_err());
        assert!(check("get_settings", &locked, Some(Role::Owner)).is_err());
        assert!(check("staff_sign_in", &locked, None).is_err());
        assert!(check("access_status", &locked, None).is_ok());
        assert!(check("install_license", &locked, None).is_ok());
    }
}
