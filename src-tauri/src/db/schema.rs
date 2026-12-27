//! Schema migrations. A released migration must never be edited; add a new one.

/// Stored timestamps must match `YYYY-MM-DDTHH:MM:SS` (Asia/Kolkata civil time).
macro_rules! ts_check {
    ($col:literal) => {
        concat!(
            $col,
            " GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]-[0-3][0-9]T[0-2][0-9]:[0-5][0-9]:[0-5][0-9]'"
        )
    };
}

pub const MIGRATION_V1: &str = concat!(
    "
CREATE TABLE schema_migrations (
    version        INTEGER PRIMARY KEY,
    applied_at     TEXT NOT NULL CHECK (", ts_check!("applied_at"), "),
    sqlite_version TEXT NOT NULL
);

CREATE TABLE shop_settings (
    id                  INTEGER PRIMARY KEY CHECK (id = 1),
    shop_name           TEXT NOT NULL DEFAULT '',
    gst_price_mode      TEXT CHECK (gst_price_mode IS NULL OR gst_price_mode IN ('tax_exclusive', 'tax_inclusive')),
    gst_rate_bps        INTEGER NOT NULL DEFAULT 500 CHECK (gst_rate_bps >= 0),
    gst_split_cgst_sgst INTEGER NOT NULL DEFAULT 1 CHECK (gst_split_cgst_sgst IN (0, 1)),
    updated_at          TEXT NOT NULL CHECK (", ts_check!("updated_at"), ")
);

CREATE TABLE dining_tables (
    id     INTEGER PRIMARY KEY,
    name   TEXT NOT NULL UNIQUE,
    seats  INTEGER NOT NULL DEFAULT 4 CHECK (seats > 0),
    status TEXT NOT NULL DEFAULT 'free' CHECK (status IN ('free', 'occupied', 'reserved', 'inactive'))
);
CREATE INDEX idx_dining_tables_status ON dining_tables (status);

CREATE TABLE menu_categories (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    sort_order INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE menu_items (
    id          INTEGER PRIMARY KEY,
    category_id INTEGER NOT NULL REFERENCES menu_categories (id),
    name        TEXT NOT NULL,
    price_paise INTEGER NOT NULL CHECK (price_paise >= 0),
    active      INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
);
CREATE INDEX idx_menu_items_category_active ON menu_items (category_id, active);

CREATE TABLE order_sessions (
    id        INTEGER PRIMARY KEY,
    kind      TEXT NOT NULL CHECK (kind IN ('dine_in', 'takeaway', 'aggregator')),
    table_id  INTEGER REFERENCES dining_tables (id),
    status    TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'billed', 'cancelled')),
    opened_at TEXT NOT NULL CHECK (", ts_check!("opened_at"), "),
    closed_at TEXT CHECK (closed_at IS NULL OR ", ts_check!("closed_at"), "),
    CHECK ((kind = 'dine_in') = (table_id IS NOT NULL))
);
CREATE INDEX idx_order_sessions_table_status ON order_sessions (table_id, status);

CREATE TABLE order_lines (
    id               INTEGER PRIMARY KEY,
    session_id       INTEGER NOT NULL REFERENCES order_sessions (id),
    menu_item_id     INTEGER REFERENCES menu_items (id),
    item_name        TEXT NOT NULL,
    quantity         INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_paise INTEGER NOT NULL CHECK (unit_price_paise >= 0),
    line_total_paise INTEGER NOT NULL CHECK (line_total_paise = quantity * unit_price_paise),
    created_at       TEXT NOT NULL CHECK (", ts_check!("created_at"), ")
);
CREATE INDEX idx_order_lines_session ON order_lines (session_id);

CREATE TABLE bills (
    id                   INTEGER PRIMARY KEY,
    bill_number          TEXT NOT NULL,
    session_id           INTEGER NOT NULL UNIQUE REFERENCES order_sessions (id),
    finalized_at         TEXT NOT NULL CHECK (", ts_check!("finalized_at"), "),
    tax_mode             TEXT NOT NULL CHECK (tax_mode IN ('tax_exclusive', 'tax_inclusive', 'aggregator_eco')),
    gst_rate_bps         INTEGER NOT NULL CHECK (gst_rate_bps >= 0),
    items_subtotal_paise INTEGER NOT NULL CHECK (items_subtotal_paise >= 0),
    discount_paise       INTEGER NOT NULL CHECK (discount_paise >= 0 AND discount_paise <= items_subtotal_paise),
    discount_clamped     INTEGER NOT NULL CHECK (discount_clamped IN (0, 1)),
    adjustments_paise    INTEGER NOT NULL,
    amount_paise         INTEGER NOT NULL CHECK (amount_paise >= 0),
    taxable_paise        INTEGER NOT NULL CHECK (taxable_paise >= 0),
    gst_paise            INTEGER NOT NULL CHECK (gst_paise >= 0),
    cgst_paise           INTEGER,
    sgst_paise           INTEGER,
    grand_total_paise    INTEGER NOT NULL CHECK (grand_total_paise = taxable_paise + gst_paise),
    payment_method       TEXT NOT NULL CHECK (payment_method IN ('cash', 'card', 'upi', 'aggregator')),
    CHECK ((cgst_paise IS NULL) = (sgst_paise IS NULL)),
    CHECK (cgst_paise IS NULL OR cgst_paise + sgst_paise = gst_paise),
    CHECK ((tax_mode = 'aggregator_eco') = (payment_method = 'aggregator')),
    CHECK (tax_mode <> 'aggregator_eco' OR (gst_rate_bps = 0 AND gst_paise = 0))
);
CREATE UNIQUE INDEX idx_bills_bill_number ON bills (bill_number);
CREATE INDEX idx_bills_finalized_at ON bills (finalized_at);
CREATE INDEX idx_bills_tax_mode ON bills (tax_mode);

CREATE TRIGGER bills_no_update BEFORE UPDATE ON bills
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bills_no_delete BEFORE DELETE ON bills
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;

CREATE TABLE aggregator_orders (
    id                INTEGER PRIMARY KEY,
    channel           TEXT NOT NULL,
    external_order_id TEXT NOT NULL,
    session_id        INTEGER REFERENCES order_sessions (id),
    status            TEXT NOT NULL CHECK (status IN ('received', 'accepted', 'preparing', 'ready', 'picked_up', 'delivered', 'cancelled')),
    food_value_paise  INTEGER NOT NULL CHECK (food_value_paise >= 0),
    received_at       TEXT NOT NULL CHECK (", ts_check!("received_at"), "),
    UNIQUE (channel, external_order_id)
);
CREATE INDEX idx_aggregator_orders_status ON aggregator_orders (status);

CREATE TABLE menu_item_map (
    id           INTEGER PRIMARY KEY,
    channel      TEXT NOT NULL,
    external_id  TEXT NOT NULL,
    menu_item_id INTEGER NOT NULL REFERENCES menu_items (id)
);
CREATE UNIQUE INDEX idx_menu_item_map_channel_external ON menu_item_map (channel, external_id);
"
);

/// Floor service: one open session per table, order lines locked once a
/// session closes, cancel reasons, and cash tendered/change on bills.
pub const MIGRATION_V2: &str = "
ALTER TABLE order_sessions ADD COLUMN cancel_reason TEXT;
ALTER TABLE bills ADD COLUMN cash_tendered_paise INTEGER;
ALTER TABLE bills ADD COLUMN change_paise INTEGER;

UPDATE dining_tables SET status = 'occupied'
WHERE status IN ('free', 'reserved')
  AND id IN (SELECT table_id FROM order_sessions WHERE status = 'open' AND table_id IS NOT NULL);

CREATE UNIQUE INDEX idx_order_sessions_one_open_per_table
    ON order_sessions (table_id) WHERE status = 'open' AND table_id IS NOT NULL;

CREATE TRIGGER order_sessions_closed_is_final BEFORE UPDATE ON order_sessions
WHEN OLD.status <> 'open'
BEGIN
    SELECT RAISE(ABORT, 'a billed or cancelled session cannot change');
END;

CREATE TRIGGER order_sessions_cancel_needs_reason BEFORE UPDATE OF status ON order_sessions
WHEN NEW.status = 'cancelled'
  AND EXISTS (SELECT 1 FROM order_lines WHERE session_id = NEW.id)
  AND trim(COALESCE(NEW.cancel_reason, '')) = ''
BEGIN
    SELECT RAISE(ABORT, 'cancelling a session with items needs a reason');
END;

CREATE TRIGGER order_lines_lock_insert BEFORE INSERT ON order_lines
WHEN (SELECT status FROM order_sessions WHERE id = NEW.session_id) IS NOT 'open'
BEGIN
    SELECT RAISE(ABORT, 'order lines can only change while the session is open');
END;
CREATE TRIGGER order_lines_lock_update BEFORE UPDATE ON order_lines
WHEN (SELECT status FROM order_sessions WHERE id = OLD.session_id) IS NOT 'open'
  OR (SELECT status FROM order_sessions WHERE id = NEW.session_id) IS NOT 'open'
BEGIN
    SELECT RAISE(ABORT, 'order lines can only change while the session is open');
END;
CREATE TRIGGER order_lines_lock_delete BEFORE DELETE ON order_lines
WHEN (SELECT status FROM order_sessions WHERE id = OLD.session_id) IS NOT 'open'
BEGIN
    SELECT RAISE(ABORT, 'order lines can only change while the session is open');
END;

CREATE TRIGGER bills_cash_consistency BEFORE INSERT ON bills
WHEN (NEW.payment_method = 'cash' AND (
        NEW.cash_tendered_paise IS NULL
        OR NEW.cash_tendered_paise < NEW.grand_total_paise
        OR NEW.change_paise IS NOT NEW.cash_tendered_paise - NEW.grand_total_paise))
  OR (NEW.payment_method <> 'cash' AND (
        NEW.cash_tendered_paise IS NOT NULL OR NEW.change_paise IS NOT NULL))
BEGIN
    SELECT RAISE(ABORT, 'cash tendered and change do not match the payment');
END;
";

/// Configurable operations and printing: per-restaurant settings, payment
/// methods, versioned business profiles, KOTs and bill print records. The
/// bills table is rebuilt (SQLite can't alter CHECK constraints); every
/// existing row is copied unchanged and recorded as a regular-GST bill.
pub const MIGRATION_V3: &str = concat!(
    "
ALTER TABLE shop_settings ADD COLUMN gst_registration_type TEXT NOT NULL DEFAULT 'regular'
    CHECK (gst_registration_type IN ('regular', 'composition', 'unregistered'));
ALTER TABLE shop_settings ADD COLUMN round_off_enabled INTEGER NOT NULL DEFAULT 0
    CHECK (round_off_enabled IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN bill_number_prefix TEXT NOT NULL DEFAULT ''
    CHECK (length(bill_number_prefix) <= 8 AND bill_number_prefix NOT GLOB '*[^A-Za-z0-9/-]*');
ALTER TABLE shop_settings ADD COLUMN bill_number_reset TEXT NOT NULL DEFAULT 'financial_year'
    CHECK (bill_number_reset IN ('financial_year', 'calendar_year', 'never'));
ALTER TABLE shop_settings ADD COLUMN bill_number_digits INTEGER NOT NULL DEFAULT 6
    CHECK (bill_number_digits BETWEEN 1 AND 10);
ALTER TABLE shop_settings ADD COLUMN dine_in_enabled INTEGER NOT NULL DEFAULT 1
    CHECK (dine_in_enabled IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN takeaway_enabled INTEGER NOT NULL DEFAULT 1
    CHECK (takeaway_enabled IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN cancel_reason_required INTEGER NOT NULL DEFAULT 1
    CHECK (cancel_reason_required IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN kot_enabled INTEGER NOT NULL DEFAULT 1
    CHECK (kot_enabled IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN paper_width_mm INTEGER NOT NULL DEFAULT 80
    CHECK (paper_width_mm BETWEEN 40 AND 300);
ALTER TABLE shop_settings ADD COLUMN print_font_size_pt INTEGER NOT NULL DEFAULT 10
    CHECK (print_font_size_pt BETWEEN 6 AND 20);
ALTER TABLE shop_settings ADD COLUMN print_margin_mm INTEGER NOT NULL DEFAULT 2
    CHECK (print_margin_mm BETWEEN 0 AND 25);
ALTER TABLE shop_settings ADD COLUMN print_show_customer INTEGER NOT NULL DEFAULT 1
    CHECK (print_show_customer IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN print_show_sac INTEGER NOT NULL DEFAULT 1
    CHECK (print_show_sac IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN print_show_footer INTEGER NOT NULL DEFAULT 1
    CHECK (print_show_footer IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN print_mark_duplicate INTEGER NOT NULL DEFAULT 1
    CHECK (print_mark_duplicate IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN bill_copies INTEGER NOT NULL DEFAULT 1
    CHECK (bill_copies BETWEEN 1 AND 5);
ALTER TABLE shop_settings ADD COLUMN kot_copies INTEGER NOT NULL DEFAULT 1
    CHECK (kot_copies BETWEEN 1 AND 5);

CREATE TABLE payment_methods (
    code               TEXT PRIMARY KEY
                       CHECK (length(code) BETWEEN 1 AND 32 AND code NOT GLOB '*[^a-z0-9_]*'),
    label              TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (trim(label) <> ''),
    asks_cash_tendered INTEGER NOT NULL DEFAULT 0 CHECK (asks_cash_tendered IN (0, 1)),
    enabled            INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    system             INTEGER NOT NULL DEFAULT 0 CHECK (system IN (0, 1)),
    sort_order         INTEGER NOT NULL DEFAULT 0
);
INSERT INTO payment_methods (code, label, asks_cash_tendered, enabled, system, sort_order) VALUES
    ('cash', 'Cash', 1, 1, 0, 1),
    ('card', 'Card', 0, 1, 0, 2),
    ('upi', 'UPI', 0, 1, 0, 3),
    ('aggregator', 'Aggregator', 0, 1, 1, 1000);

CREATE TABLE shop_profiles (
    id           INTEGER PRIMARY KEY,
    legal_name   TEXT NOT NULL DEFAULT '',
    trade_name   TEXT NOT NULL DEFAULT '',
    address      TEXT NOT NULL DEFAULT '',
    state_code   TEXT,
    phone        TEXT NOT NULL DEFAULT '',
    gstin        TEXT,
    fssai_number TEXT NOT NULL DEFAULT '',
    sac_code     TEXT NOT NULL DEFAULT '996331',
    header_text  TEXT NOT NULL DEFAULT '',
    footer_text  TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL CHECK (", ts_check!("created_at"), ")
);
CREATE TRIGGER shop_profiles_no_update BEFORE UPDATE ON shop_profiles
BEGIN
    SELECT RAISE(ABORT, 'business profile versions are immutable; save a new version');
END;
CREATE TRIGGER shop_profiles_no_delete BEFORE DELETE ON shop_profiles
BEGIN
    SELECT RAISE(ABORT, 'business profile versions are immutable');
END;

DROP TRIGGER bills_no_update;
DROP TRIGGER bills_no_delete;
DROP TRIGGER bills_cash_consistency;

CREATE TABLE bills_v3 (
    id                    INTEGER PRIMARY KEY,
    bill_number           TEXT NOT NULL,
    session_id            INTEGER NOT NULL UNIQUE REFERENCES order_sessions (id),
    finalized_at          TEXT NOT NULL CHECK (", ts_check!("finalized_at"), "),
    gst_registration_type TEXT NOT NULL CHECK (gst_registration_type IN ('regular', 'composition', 'unregistered')),
    tax_mode              TEXT NOT NULL CHECK (tax_mode IN ('tax_exclusive', 'tax_inclusive', 'aggregator_eco', 'no_gst')),
    gst_rate_bps          INTEGER NOT NULL CHECK (gst_rate_bps >= 0),
    items_subtotal_paise  INTEGER NOT NULL CHECK (items_subtotal_paise >= 0),
    discount_paise        INTEGER NOT NULL CHECK (discount_paise >= 0 AND discount_paise <= items_subtotal_paise),
    discount_clamped      INTEGER NOT NULL CHECK (discount_clamped IN (0, 1)),
    adjustments_paise     INTEGER NOT NULL,
    amount_paise          INTEGER NOT NULL CHECK (amount_paise >= 0),
    taxable_paise         INTEGER NOT NULL CHECK (taxable_paise >= 0),
    gst_paise             INTEGER NOT NULL CHECK (gst_paise >= 0),
    cgst_paise            INTEGER,
    sgst_paise            INTEGER,
    round_off_paise       INTEGER NOT NULL DEFAULT 0 CHECK (round_off_paise BETWEEN -49 AND 50),
    grand_total_paise     INTEGER NOT NULL
                          CHECK (grand_total_paise >= 0 AND grand_total_paise = taxable_paise + gst_paise + round_off_paise),
    payment_method        TEXT NOT NULL REFERENCES payment_methods (code),
    cash_tendered_paise   INTEGER CHECK (cash_tendered_paise IS NULL OR cash_tendered_paise >= 0),
    change_paise          INTEGER CHECK (change_paise IS NULL OR change_paise >= 0),
    profile_id            INTEGER REFERENCES shop_profiles (id),
    customer_name         TEXT,
    customer_phone        TEXT,
    customer_gstin        TEXT,
    customer_address      TEXT,
    CHECK ((cgst_paise IS NULL) = (sgst_paise IS NULL)),
    CHECK (cgst_paise IS NULL OR cgst_paise + sgst_paise = gst_paise),
    CHECK ((tax_mode = 'aggregator_eco') = (payment_method = 'aggregator')),
    CHECK (tax_mode NOT IN ('aggregator_eco', 'no_gst') OR (gst_rate_bps = 0 AND gst_paise = 0 AND cgst_paise IS NULL)),
    CHECK (tax_mode = 'aggregator_eco' OR (tax_mode = 'no_gst') = (gst_registration_type <> 'regular'))
);
INSERT INTO bills_v3 (
    id, bill_number, session_id, finalized_at, gst_registration_type, tax_mode, gst_rate_bps,
    items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise, amount_paise,
    taxable_paise, gst_paise, cgst_paise, sgst_paise, round_off_paise, grand_total_paise,
    payment_method, cash_tendered_paise, change_paise
)
SELECT
    id, bill_number, session_id, finalized_at, 'regular', tax_mode, gst_rate_bps,
    items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise, amount_paise,
    taxable_paise, gst_paise, cgst_paise, sgst_paise, 0, grand_total_paise,
    payment_method, cash_tendered_paise, change_paise
FROM bills;
DROP TABLE bills;
ALTER TABLE bills_v3 RENAME TO bills;

CREATE UNIQUE INDEX idx_bills_bill_number ON bills (bill_number);
CREATE INDEX idx_bills_finalized_at ON bills (finalized_at);
CREATE INDEX idx_bills_tax_mode ON bills (tax_mode);

CREATE TRIGGER bills_no_update BEFORE UPDATE ON bills
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bills_no_delete BEFORE DELETE ON bills
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bills_cash_consistency BEFORE INSERT ON bills
WHEN ((SELECT asks_cash_tendered FROM payment_methods WHERE code = NEW.payment_method) = 1 AND (
        NEW.cash_tendered_paise IS NULL
        OR NEW.cash_tendered_paise < NEW.grand_total_paise
        OR NEW.change_paise IS NOT NEW.cash_tendered_paise - NEW.grand_total_paise))
  OR ((SELECT asks_cash_tendered FROM payment_methods WHERE code = NEW.payment_method) = 0 AND (
        NEW.cash_tendered_paise IS NOT NULL OR NEW.change_paise IS NOT NULL))
BEGIN
    SELECT RAISE(ABORT, 'cash tendered and change do not match the payment');
END;

CREATE TABLE bill_prints (
    id         INTEGER PRIMARY KEY,
    bill_id    INTEGER NOT NULL REFERENCES bills (id),
    printed_at TEXT NOT NULL CHECK (", ts_check!("printed_at"), ")
);
CREATE INDEX idx_bill_prints_bill ON bill_prints (bill_id);

CREATE TABLE kots (
    id         INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES order_sessions (id),
    kot_number INTEGER NOT NULL CHECK (kot_number > 0),
    printed_at TEXT NOT NULL CHECK (", ts_check!("printed_at"), "),
    UNIQUE (session_id, kot_number)
);
CREATE TABLE kot_lines (
    id             INTEGER PRIMARY KEY,
    kot_id         INTEGER NOT NULL REFERENCES kots (id),
    item_name      TEXT NOT NULL,
    quantity_delta INTEGER NOT NULL CHECK (quantity_delta <> 0)
);
CREATE INDEX idx_kot_lines_kot ON kot_lines (kot_id);
CREATE TRIGGER kots_no_update BEFORE UPDATE ON kots
BEGIN
    SELECT RAISE(ABORT, 'printed KOTs are immutable');
END;
CREATE TRIGGER kots_no_delete BEFORE DELETE ON kots
BEGIN
    SELECT RAISE(ABORT, 'printed KOTs are immutable');
END;
CREATE TRIGGER kot_lines_no_update BEFORE UPDATE ON kot_lines
BEGIN
    SELECT RAISE(ABORT, 'printed KOTs are immutable');
END;
CREATE TRIGGER kot_lines_no_delete BEFORE DELETE ON kot_lines
BEGIN
    SELECT RAISE(ABORT, 'printed KOTs are immutable');
END;

DROP TRIGGER order_sessions_cancel_needs_reason;
CREATE TRIGGER order_sessions_cancel_needs_reason BEFORE UPDATE OF status ON order_sessions
WHEN NEW.status = 'cancelled'
  AND (SELECT cancel_reason_required FROM shop_settings WHERE id = 1) = 1
  AND EXISTS (SELECT 1 FROM order_lines WHERE session_id = NEW.id)
  AND trim(COALESCE(NEW.cancel_reason, '')) = ''
BEGIN
    SELECT RAISE(ABORT, 'cancelling a session with items needs a reason');
END;
"
);

/// Floor service: moving and merging table orders, split payments, and KOT
/// notes. Existing bills each get one payment row for their full total, so
/// every bill is read the same way.
pub const MIGRATION_V4: &str = "
ALTER TABLE shop_settings ADD COLUMN split_payment_enabled INTEGER NOT NULL DEFAULT 1
    CHECK (split_payment_enabled IN (0, 1));

ALTER TABLE kots ADD COLUMN note TEXT;

CREATE TABLE bill_payments (
    id                  INTEGER PRIMARY KEY,
    bill_id             INTEGER NOT NULL REFERENCES bills (id),
    payment_method      TEXT NOT NULL REFERENCES payment_methods (code),
    amount_paise        INTEGER NOT NULL CHECK (amount_paise > 0),
    cash_tendered_paise INTEGER CHECK (cash_tendered_paise IS NULL OR cash_tendered_paise >= 0),
    change_paise        INTEGER CHECK (change_paise IS NULL OR change_paise >= 0),
    sort_order          INTEGER NOT NULL CHECK (sort_order > 0),
    UNIQUE (bill_id, payment_method),
    UNIQUE (bill_id, sort_order)
);
CREATE INDEX idx_bill_payments_bill ON bill_payments (bill_id);

INSERT INTO bill_payments (bill_id, payment_method, amount_paise, cash_tendered_paise, change_paise, sort_order)
SELECT id, payment_method, grand_total_paise, cash_tendered_paise, change_paise, 1 FROM bills;

CREATE TRIGGER bill_payments_no_update BEFORE UPDATE ON bill_payments
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bill_payments_no_delete BEFORE DELETE ON bill_payments
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bill_payments_cash_consistency BEFORE INSERT ON bill_payments
WHEN ((SELECT asks_cash_tendered FROM payment_methods WHERE code = NEW.payment_method) = 1 AND (
        NEW.cash_tendered_paise IS NULL
        OR NEW.cash_tendered_paise < NEW.amount_paise
        OR NEW.change_paise IS NOT NEW.cash_tendered_paise - NEW.amount_paise))
  OR ((SELECT asks_cash_tendered FROM payment_methods WHERE code = NEW.payment_method) = 0 AND (
        NEW.cash_tendered_paise IS NOT NULL OR NEW.change_paise IS NOT NULL))
BEGIN
    SELECT RAISE(ABORT, 'cash tendered and change do not match the payment');
END;

DROP TRIGGER bills_cash_consistency;
";

/// Aggregator intake: Swiggy and Zomato channels, ticket lines, menu mapping
/// names, and the local link a phone or tablet uses to send orders.
pub const MIGRATION_V5: &str = "
ALTER TABLE menu_item_map ADD COLUMN external_name TEXT NOT NULL DEFAULT '';

CREATE TABLE aggregator_channels (
    code    TEXT PRIMARY KEY
            CHECK (length(code) BETWEEN 1 AND 32 AND code NOT GLOB '*[^a-z0-9_]*'),
    label   TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (trim(label) <> ''),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1))
);
INSERT INTO aggregator_channels (code, label, enabled) VALUES
    ('swiggy', 'Swiggy', 1),
    ('zomato', 'Zomato', 1);

CREATE TABLE aggregator_order_lines (
    id               INTEGER PRIMARY KEY,
    order_id         INTEGER NOT NULL REFERENCES aggregator_orders (id),
    external_id      TEXT,
    item_name        TEXT NOT NULL CHECK (trim(item_name) <> ''),
    menu_item_id     INTEGER REFERENCES menu_items (id),
    quantity         INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_paise INTEGER NOT NULL CHECK (unit_price_paise >= 0),
    line_total_paise INTEGER NOT NULL CHECK (line_total_paise = quantity * unit_price_paise)
);
CREATE INDEX idx_aggregator_order_lines_order ON aggregator_order_lines (order_id);

ALTER TABLE aggregator_orders ADD COLUMN food_value_overridden INTEGER NOT NULL DEFAULT 0
    CHECK (food_value_overridden IN (0, 1));

CREATE TABLE aggregator_link (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    enabled      INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    port         INTEGER NOT NULL DEFAULT 17840 CHECK (port BETWEEN 1024 AND 65535),
    pairing_code TEXT NOT NULL CHECK (length(pairing_code) = 6 AND pairing_code NOT GLOB '*[^0-9]*')
);
INSERT INTO aggregator_link (id, enabled, port, pairing_code) VALUES (1, 1, 17840, '000000');
";

/// Silent printing: bill and KOT printers chosen in Settings.
pub const MIGRATION_V6: &str = "
ALTER TABLE shop_settings ADD COLUMN silent_print INTEGER NOT NULL DEFAULT 0
    CHECK (silent_print IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN bill_printer TEXT NOT NULL DEFAULT '';
ALTER TABLE shop_settings ADD COLUMN kot_printer TEXT NOT NULL DEFAULT '';
";

/// Split bills: a second open session may sit on the same table while part of
/// the order is billed separately. The table's own open order stays unique.
pub const MIGRATION_V7: &str = "
ALTER TABLE order_sessions ADD COLUMN split_from_session_id INTEGER
    REFERENCES order_sessions (id);

DROP INDEX idx_order_sessions_one_open_per_table;
CREATE UNIQUE INDEX idx_order_sessions_one_open_per_table
    ON order_sessions (table_id)
    WHERE status = 'open' AND table_id IS NOT NULL AND split_from_session_id IS NULL;
";

/// Staff logins, thermal printing, kitchen stations, bill logo and UPI QR,
/// and live aggregator connections.
pub const MIGRATION_V8: &str = concat!(
    "
ALTER TABLE shop_settings ADD COLUMN escpos_print INTEGER NOT NULL DEFAULT 0
    CHECK (escpos_print IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN auto_cut INTEGER NOT NULL DEFAULT 1
    CHECK (auto_cut IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN print_show_logo INTEGER NOT NULL DEFAULT 1
    CHECK (print_show_logo IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN logo_png TEXT NOT NULL DEFAULT '';
ALTER TABLE shop_settings ADD COLUMN upi_id TEXT NOT NULL DEFAULT '';
ALTER TABLE shop_settings ADD COLUMN upi_qr_mode TEXT NOT NULL DEFAULT 'upi_only'
    CHECK (upi_qr_mode IN ('off', 'upi_only', 'always'));
ALTER TABLE shop_settings ADD COLUMN aggregator_print_on_accept INTEGER NOT NULL DEFAULT 0
    CHECK (aggregator_print_on_accept IN (0, 1));
ALTER TABLE shop_settings ADD COLUMN staff_login_enabled INTEGER NOT NULL DEFAULT 0
    CHECK (staff_login_enabled IN (0, 1));

CREATE TABLE kitchen_stations (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (trim(name) <> ''),
    printer TEXT NOT NULL DEFAULT '',
    active  INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
);
ALTER TABLE menu_categories ADD COLUMN kitchen_station_id INTEGER
    REFERENCES kitchen_stations (id);

CREATE TABLE staff (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (trim(name) <> ''),
    role       TEXT NOT NULL CHECK (role IN ('owner', 'manager', 'cashier')),
    pin_salt   TEXT NOT NULL,
    pin_hash   TEXT NOT NULL,
    active     INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at TEXT NOT NULL CHECK (", ts_check!("created_at"), ")
);

CREATE TABLE bill_staff (
    bill_id    INTEGER PRIMARY KEY REFERENCES bills (id),
    staff_id   INTEGER NOT NULL REFERENCES staff (id),
    staff_name TEXT NOT NULL
);
CREATE TRIGGER bill_staff_no_update BEFORE UPDATE ON bill_staff
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;
CREATE TRIGGER bill_staff_no_delete BEFORE DELETE ON bill_staff
BEGIN
    SELECT RAISE(ABORT, 'finalized bills are immutable');
END;

CREATE TABLE aggregator_connections (
    channel          TEXT PRIMARY KEY REFERENCES aggregator_channels (code),
    url              TEXT NOT NULL DEFAULT '',
    enabled          INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    interval_seconds INTEGER NOT NULL DEFAULT 30 CHECK (interval_seconds BETWEEN 10 AND 3600),
    last_checked_at  TEXT CHECK (last_checked_at IS NULL OR ", ts_check!("last_checked_at"), "),
    last_error       TEXT
);
"
);

/// Bills printed for the customer before payment is taken.
pub const MIGRATION_V9: &str = concat!(
    "
CREATE TABLE prebills (
    session_id        INTEGER PRIMARY KEY REFERENCES order_sessions (id),
    printed_at        TEXT NOT NULL CHECK (", ts_check!("printed_at"), "),
    discount_kind     TEXT NOT NULL CHECK (discount_kind IN ('none', 'fixed', 'percent_bps')),
    discount_value    INTEGER NOT NULL DEFAULT 0,
    adjustments_paise INTEGER NOT NULL DEFAULT 0,
    grand_total_paise INTEGER NOT NULL,
    customer_name     TEXT,
    customer_phone    TEXT,
    customer_gstin    TEXT,
    customer_address  TEXT
);
"
);

/// `(version, sql)` in order. Index `n` holds the migration to version `n + 1`.
pub const MIGRATIONS: &[(i64, &str)] = &[
    (1, MIGRATION_V1),
    (2, MIGRATION_V2),
    (3, MIGRATION_V3),
    (4, MIGRATION_V4),
    (5, MIGRATION_V5),
    (6, MIGRATION_V6),
    (7, MIGRATION_V7),
    (8, MIGRATION_V8),
    (9, MIGRATION_V9),
];
