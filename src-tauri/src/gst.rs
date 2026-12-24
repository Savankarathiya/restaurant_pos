//! GST bill arithmetic. All money is integer paise.
//!
//! Discount and adjustments are applied before GST in both price modes.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GstPriceMode {
    TaxExclusive,
    TaxInclusive,
}

impl GstPriceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            GstPriceMode::TaxExclusive => "tax_exclusive",
            GstPriceMode::TaxInclusive => "tax_inclusive",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tax_exclusive" => Some(GstPriceMode::TaxExclusive),
            "tax_inclusive" => Some(GstPriceMode::TaxInclusive),
            _ => None,
        }
    }
}

/// How the restaurant is registered under GST. Only `Regular` charges GST;
/// composition and unregistered businesses must not collect tax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GstRegistration {
    Regular,
    Composition,
    Unregistered,
}

impl GstRegistration {
    pub fn as_str(self) -> &'static str {
        match self {
            GstRegistration::Regular => "regular",
            GstRegistration::Composition => "composition",
            GstRegistration::Unregistered => "unregistered",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "regular" => Some(GstRegistration::Regular),
            "composition" => Some(GstRegistration::Composition),
            "unregistered" => Some(GstRegistration::Unregistered),
            _ => None,
        }
    }

    pub fn charges_gst(self) -> bool {
        self == GstRegistration::Regular
    }

    pub fn needs_gstin(self) -> bool {
        self != GstRegistration::Unregistered
    }
}

/// The mode recorded on a finalized bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxMode {
    TaxExclusive,
    TaxInclusive,
    AggregatorEco,
    /// Composition or unregistered restaurant: no GST collected.
    NoGst,
}

impl TaxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            TaxMode::TaxExclusive => "tax_exclusive",
            TaxMode::TaxInclusive => "tax_inclusive",
            TaxMode::AggregatorEco => "aggregator_eco",
            TaxMode::NoGst => "no_gst",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tax_exclusive" => Some(TaxMode::TaxExclusive),
            "tax_inclusive" => Some(TaxMode::TaxInclusive),
            "aggregator_eco" => Some(TaxMode::AggregatorEco),
            "no_gst" => Some(TaxMode::NoGst),
            _ => None,
        }
    }
}

impl From<GstPriceMode> for TaxMode {
    fn from(mode: GstPriceMode) -> Self {
        match mode {
            GstPriceMode::TaxExclusive => TaxMode::TaxExclusive,
            GstPriceMode::TaxInclusive => TaxMode::TaxInclusive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Discount {
    None,
    /// Paise.
    Fixed(i64),
    /// Basis points of the items subtotal; 10000 = 100%.
    PercentBps(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GstConfig {
    pub registration: GstRegistration,
    /// Required only when `registration` is `Regular`.
    pub mode: Option<GstPriceMode>,
    pub rate_bps: i64,
    pub split_cgst_sgst: bool,
    /// Round the grand total to the nearest rupee (half up).
    pub round_off: bool,
}

impl GstConfig {
    /// Regular registration, no round-off.
    pub fn regular(mode: Option<GstPriceMode>, rate_bps: i64, split_cgst_sgst: bool) -> Self {
        GstConfig {
            registration: GstRegistration::Regular,
            mode,
            rate_bps,
            split_cgst_sgst,
            round_off: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillTotals {
    pub tax_mode: TaxMode,
    pub gst_rate_bps: i64,
    pub items_subtotal: i64,
    /// Discount actually applied, after clamping.
    pub discount: i64,
    pub discount_clamped: bool,
    pub adjustments: i64,
    /// `max(0, items_subtotal - discount + adjustments)`.
    pub amount: i64,
    pub taxable: i64,
    pub gst: i64,
    pub cgst: Option<i64>,
    pub sgst: Option<i64>,
    /// Added to `taxable + gst` to reach a whole-rupee grand total; 0 when
    /// round-off is off. Between -49 and +50 paise.
    pub round_off: i64,
    pub grand_total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GstError {
    GstModeNotChosen,
    NegativeLineTotal(i64),
    NegativeDiscount(i64),
    NegativeRate(i64),
    NegativeFoodValue(i64),
    Overflow,
}

impl fmt::Display for GstError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GstError::GstModeNotChosen => {
                write!(f, "GST price mode has not been chosen; refusing to calculate")
            }
            GstError::NegativeLineTotal(v) => write!(f, "line total cannot be negative ({v})"),
            GstError::NegativeDiscount(v) => write!(f, "discount cannot be negative ({v})"),
            GstError::NegativeRate(v) => write!(f, "GST rate cannot be negative ({v} bps)"),
            GstError::NegativeFoodValue(v) => write!(f, "food value cannot be negative ({v})"),
            GstError::Overflow => write!(f, "amount is too large"),
        }
    }
}

impl std::error::Error for GstError {}

/// `round_half_up(numerator / denominator)` for non-negative operands.
pub fn round_half_up_div(numerator: i128, denominator: i128) -> i128 {
    assert!(denominator > 0, "denominator must be positive");
    assert!(numerator >= 0, "numerator must be non-negative");
    (numerator * 2 + denominator) / (denominator * 2)
}

fn to_paise(value: i128) -> Result<i64, GstError> {
    i64::try_from(value).map_err(|_| GstError::Overflow)
}

pub fn compute_bill(
    line_totals: &[i64],
    discount: Discount,
    adjustments: i64,
    config: &GstConfig,
) -> Result<BillTotals, GstError> {
    let mode = if config.registration.charges_gst() {
        if config.rate_bps < 0 {
            return Err(GstError::NegativeRate(config.rate_bps));
        }
        Some(config.mode.ok_or(GstError::GstModeNotChosen)?)
    } else {
        None
    };

    let mut items_subtotal: i64 = 0;
    for &line in line_totals {
        if line < 0 {
            return Err(GstError::NegativeLineTotal(line));
        }
        items_subtotal = items_subtotal.checked_add(line).ok_or(GstError::Overflow)?;
    }

    let requested = match discount {
        Discount::None => 0,
        Discount::Fixed(paise) => {
            if paise < 0 {
                return Err(GstError::NegativeDiscount(paise));
            }
            paise
        }
        Discount::PercentBps(bps) => {
            if bps < 0 {
                return Err(GstError::NegativeDiscount(bps));
            }
            to_paise(round_half_up_div(
                i128::from(items_subtotal) * i128::from(bps),
                10_000,
            ))?
        }
    };
    let discount_clamped = requested > items_subtotal;
    let discount = requested.min(items_subtotal);

    let amount = (items_subtotal - discount)
        .checked_add(adjustments)
        .ok_or(GstError::Overflow)?
        .max(0);

    let rate = i128::from(config.rate_bps);
    let (tax_mode, gst_rate_bps, taxable, gst, before_round_off) = match mode {
        Some(GstPriceMode::TaxExclusive) => {
            let gst = to_paise(round_half_up_div(i128::from(amount) * rate, 10_000))?;
            let total = amount.checked_add(gst).ok_or(GstError::Overflow)?;
            (TaxMode::TaxExclusive, config.rate_bps, amount, gst, total)
        }
        Some(GstPriceMode::TaxInclusive) => {
            let gst = to_paise(round_half_up_div(i128::from(amount) * rate, 10_000 + rate))?;
            (TaxMode::TaxInclusive, config.rate_bps, amount - gst, gst, amount)
        }
        None => (TaxMode::NoGst, 0, amount, 0, amount),
    };

    let (cgst, sgst) = if mode.is_some() && config.split_cgst_sgst {
        let cgst = gst / 2;
        (Some(cgst), Some(gst - cgst))
    } else {
        (None, None)
    };

    let round_off = if config.round_off {
        to_paise(round_half_up_div(i128::from(before_round_off), 100) * 100)? - before_round_off
    } else {
        0
    };

    Ok(BillTotals {
        tax_mode,
        gst_rate_bps,
        items_subtotal,
        discount,
        discount_clamped,
        adjustments,
        amount,
        taxable,
        gst,
        cgst,
        sgst,
        round_off,
        grand_total: before_round_off + round_off,
    })
}

/// Aggregator (e-commerce operator) sales: the operator remits GST, so the
/// restaurant adds none. Does not depend on the shop's GST price mode.
pub fn aggregator_sale_totals(food_value: i64) -> Result<BillTotals, GstError> {
    if food_value < 0 {
        return Err(GstError::NegativeFoodValue(food_value));
    }
    Ok(BillTotals {
        tax_mode: TaxMode::AggregatorEco,
        gst_rate_bps: 0,
        items_subtotal: food_value,
        discount: 0,
        discount_clamped: false,
        adjustments: 0,
        amount: food_value,
        taxable: food_value,
        gst: 0,
        cgst: None,
        sgst: None,
        round_off: 0,
        grand_total: food_value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_half_up_div_cases() {
        assert_eq!(round_half_up_div(0, 7), 0);
        assert_eq!(round_half_up_div(4, 10), 0);
        assert_eq!(round_half_up_div(5, 10), 1);
        assert_eq!(round_half_up_div(15, 10), 2);
        assert_eq!(round_half_up_div(25, 10), 3);
        assert_eq!(round_half_up_div(24, 10), 2);
    }

    #[test]
    fn mode_strings_round_trip() {
        for mode in [GstPriceMode::TaxExclusive, GstPriceMode::TaxInclusive] {
            assert_eq!(GstPriceMode::parse(mode.as_str()), Some(mode));
        }
        for mode in [
            TaxMode::TaxExclusive,
            TaxMode::TaxInclusive,
            TaxMode::AggregatorEco,
            TaxMode::NoGst,
        ] {
            assert_eq!(TaxMode::parse(mode.as_str()), Some(mode));
        }
        for reg in [
            GstRegistration::Regular,
            GstRegistration::Composition,
            GstRegistration::Unregistered,
        ] {
            assert_eq!(GstRegistration::parse(reg.as_str()), Some(reg));
        }
        assert_eq!(GstPriceMode::parse("aggregator_eco"), None);
    }

    #[test]
    fn negative_adjustments_floor_amount_at_zero() {
        let config = GstConfig::regular(Some(GstPriceMode::TaxExclusive), 500, true);
        let totals = compute_bill(&[1_000], Discount::Fixed(400), -900, &config).unwrap();
        assert_eq!(totals.amount, 0);
        assert_eq!(totals.gst, 0);
        assert_eq!(totals.grand_total, 0);
        assert!(!totals.discount_clamped);
    }

    #[test]
    fn rejects_negative_inputs() {
        let config = GstConfig::regular(Some(GstPriceMode::TaxExclusive), 500, true);
        assert_eq!(
            compute_bill(&[-1], Discount::None, 0, &config),
            Err(GstError::NegativeLineTotal(-1))
        );
        assert_eq!(
            compute_bill(&[100], Discount::Fixed(-5), 0, &config),
            Err(GstError::NegativeDiscount(-5))
        );
        assert_eq!(
            aggregator_sale_totals(-1),
            Err(GstError::NegativeFoodValue(-1))
        );
    }

    #[test]
    fn no_split_leaves_cgst_sgst_empty() {
        let config = GstConfig::regular(Some(GstPriceMode::TaxExclusive), 1_800, false);
        let totals = compute_bill(&[10_000], Discount::None, 0, &config).unwrap();
        assert_eq!(totals.gst, 1_800);
        assert_eq!((totals.cgst, totals.sgst), (None, None));
    }
}
