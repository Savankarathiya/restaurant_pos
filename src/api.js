import { invoke } from "@tauri-apps/api/core";

export const api = {
  dbStatus: () => invoke("db_status"),

  getSettings: () => invoke("get_settings"),
  saveGstSettings: (settings) => invoke("save_gst_settings", { settings }),
  saveBillNumbering: (numbering) => invoke("save_bill_numbering", { numbering }),
  previewBillNumber: (numbering) => invoke("preview_bill_number", { numbering }),
  saveOperationSettings: (settings) => invoke("save_operation_settings", { settings }),
  savePrintSettings: (settings) => invoke("save_print_settings", { settings }),

  getProfile: () => invoke("get_profile"),
  saveProfile: (profile) => invoke("save_profile", { profile }),
  listStates: () => invoke("list_states"),

  listPaymentMethods: (enabledOnly) => invoke("list_payment_methods", { enabledOnly }),
  addPaymentMethod: (label, asksCashTendered) =>
    invoke("add_payment_method", { label, asksCashTendered }),
  updatePaymentMethod: (code, label, asksCashTendered, enabled) =>
    invoke("update_payment_method", { code, label, asksCashTendered, enabled }),

  listCategories: () => invoke("list_menu_categories"),
  addCategory: (name) => invoke("add_menu_category", { name }),
  renameCategory: (categoryId, name) => invoke("rename_menu_category", { categoryId, name }),
  listMenuItems: (activeOnly) => invoke("list_menu_items", { activeOnly }),
  addMenuItem: (categoryId, name, pricePaise) =>
    invoke("add_menu_item", { categoryId, name, pricePaise }),
  updateMenuItem: (itemId, categoryId, name, pricePaise, active) =>
    invoke("update_menu_item", { itemId, categoryId, name, pricePaise, active }),

  listTables: () => invoke("list_tables"),
  addTable: (name, seats) => invoke("add_table", { name, seats }),
  updateTable: (tableId, name, seats) => invoke("update_table", { tableId, name, seats }),
  setTableStatus: (tableId, status) => invoke("set_table_status", { tableId, status }),

  openDineIn: (tableId) => invoke("open_dine_in", { tableId }),
  openTakeaway: () => invoke("open_takeaway"),
  listOpenSessions: () => invoke("list_open_sessions"),
  getSession: (sessionId) => invoke("get_session", { sessionId }),
  addItemToSession: (sessionId, menuItemId, quantity) =>
    invoke("add_item_to_session", { sessionId, menuItemId, quantity }),
  setLineQuantity: (lineId, quantity) => invoke("set_line_quantity", { lineId, quantity }),
  removeLine: (lineId) => invoke("remove_line", { lineId }),
  cancelSession: (sessionId, reason) => invoke("cancel_session", { sessionId, reason }),

  pendingKot: (sessionId) => invoke("pending_kot", { sessionId }),
  createKot: (sessionId) => invoke("create_kot", { sessionId }),
  listKots: (sessionId) => invoke("list_kots", { sessionId }),
  reprintKot: (kotId) => invoke("reprint_kot", { kotId }),

  previewBill: (sessionId, discount, adjustmentsPaise) =>
    invoke("preview_bill", { sessionId, discount, adjustmentsPaise }),
  finalizeBill: (sessionId, discount, adjustmentsPaise, payments, customer) =>
    invoke("finalize_bill", { sessionId, discount, adjustmentsPaise, payments, customer }),
  moveSession: (sessionId, tableId) => invoke("move_session", { sessionId, tableId }),
  mergeSessions: (fromSessionId, intoSessionId) =>
    invoke("merge_sessions", { fromSessionId, intoSessionId }),
  listBills: (limit) => invoke("list_bills", { limit }),
  getBillDetail: (billId) => invoke("get_bill_detail", { billId }),
  printBill: (billId) => invoke("print_bill", { billId }),

  dashboardPeriods: () => invoke("dashboard_periods"),
  dashboardReport: (from, to) => invoke("dashboard_report", { from, to }),
  exportDashboardRegister: (from, to, path, format) =>
    invoke("export_dashboard_register", { from, to, path, format }),

  backupStatus: () => invoke("backup_status"),
  backupSetUp: (password) => invoke("backup_set_up", { password }),
  backupUnlock: (secret) => invoke("backup_unlock", { secret }),
  backupChangePassword: (current, newPassword) =>
    invoke("backup_change_password", { current, newPassword }),
  backupNewRecoveryKey: (current) => invoke("backup_new_recovery_key", { current }),
  backupAddDestination: (path, label, kind) =>
    invoke("backup_add_destination", { path, label, kind }),
  backupUpdateDestination: (id, label, kind, enabled) =>
    invoke("backup_update_destination", { id, label, kind, enabled }),
  backupRemoveDestination: (id) => invoke("backup_remove_destination", { id }),
  backupTestDestination: (id) => invoke("backup_test_destination", { id }),
  backupSaveOptions: (options) => invoke("backup_save_options", { options }),
  backupNow: () => invoke("backup_now"),
  isFreshInstall: () => invoke("is_fresh_install"),
  restorePrepare: (path, secret) => invoke("restore_prepare", { path, secret }),
  restoreCancel: () => invoke("restore_cancel"),
  restoreExecute: (token, confirmText, acceptLostBills) =>
    invoke("restore_execute", { token, confirmText, acceptLostBills }),
};
