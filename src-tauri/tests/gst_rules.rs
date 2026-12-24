use restaurant_pos_lib::gst::{
    aggregator_sale_totals, compute_bill, Discount, GstConfig, GstError, GstPriceMode,
    GstRegistration, TaxMode,
};

fn exclusive(rate_bps: i64) -> GstConfig {
    GstConfig::regular(Some(GstPriceMode::TaxExclusive), rate_bps, true)
}

fn inclusive(rate_bps: i64) -> GstConfig {
    GstConfig::regular(Some(GstPriceMode::TaxInclusive), rate_bps, true)
}

fn with_round_off(config: GstConfig) -> GstConfig {
    GstConfig {
        round_off: true,
        ..config
    }
}

#[test]
fn zero_discount_exclusive() {
    let t = compute_bill(&[25_000, 15_000], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.tax_mode, TaxMode::TaxExclusive);
    assert_eq!(t.items_subtotal, 40_000);
    assert_eq!(t.discount, 0);
    assert!(!t.discount_clamped);
    assert_eq!(t.amount, 40_000);
    assert_eq!(t.taxable, 40_000);
    assert_eq!(t.gst, 2_000);
    assert_eq!(t.cgst, Some(1_000));
    assert_eq!(t.sgst, Some(1_000));
    assert_eq!(t.grand_total, 42_000);
}

#[test]
fn hundred_percent_discount_brings_amount_to_zero() {
    for config in [exclusive(500), inclusive(500)] {
        let t = compute_bill(&[25_000, 15_000], Discount::PercentBps(10_000), 0, &config).unwrap();
        assert_eq!(t.discount, 40_000);
        assert_eq!(t.amount, 0);
        assert_eq!(t.taxable, 0);
        assert_eq!(t.gst, 0);
        assert_eq!(t.grand_total, 0);
    }
}

#[test]
fn fixed_discount_larger_than_subtotal_is_clamped() {
    for config in [exclusive(500), inclusive(500)] {
        let t = compute_bill(&[25_000, 15_000], Discount::Fixed(50_000), 0, &config).unwrap();
        assert!(t.discount_clamped);
        assert_eq!(t.discount, 40_000);
        assert_eq!(t.amount, 0);
        assert_eq!(t.gst, 0);
        assert_eq!(t.grand_total, 0);
    }
}

#[test]
fn percent_discount_over_hundred_is_clamped() {
    let t = compute_bill(&[40_000], Discount::PercentBps(12_500), 0, &exclusive(500)).unwrap();
    assert!(t.discount_clamped);
    assert_eq!(t.discount, 40_000);
    assert_eq!(t.amount, 0);
}

#[test]
fn odd_gst_paise_remainder_goes_to_sgst() {
    // 10_010 * 5% = 500.5 -> 501 paise of GST.
    let t = compute_bill(&[10_010], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.gst, 501);
    assert_eq!(t.cgst, Some(250));
    assert_eq!(t.sgst, Some(251));

    let t = compute_bill(&[10_710], Discount::None, 0, &inclusive(500)).unwrap();
    assert_eq!(t.gst, 510);
    assert_eq!(t.cgst, Some(255));
    assert_eq!(t.sgst, Some(255));

    let t = compute_bill(&[10_731], Discount::None, 0, &inclusive(500)).unwrap();
    assert_eq!(t.gst, 511);
    assert_eq!(t.cgst, Some(255));
    assert_eq!(t.sgst, Some(256));
}

#[test]
fn exclusive_adds_gst_on_top() {
    let t = compute_bill(&[10_000], Discount::None, 0, &exclusive(1_800)).unwrap();
    assert_eq!(t.taxable, 10_000);
    assert_eq!(t.gst, 1_800);
    assert_eq!(t.grand_total, 11_800);
    assert_eq!(t.grand_total, t.amount + t.gst);
}

#[test]
fn inclusive_extracts_gst_and_grand_total_equals_amount() {
    let t = compute_bill(&[10_500], Discount::None, 0, &inclusive(500)).unwrap();
    assert_eq!(t.tax_mode, TaxMode::TaxInclusive);
    assert_eq!(t.grand_total, 10_500);
    assert_eq!(t.gst, 500);
    assert_eq!(t.taxable, 10_000);
    assert_eq!(t.taxable + t.gst, t.grand_total);

    let t = compute_bill(&[12_000], Discount::Fixed(1_500), 0, &inclusive(500)).unwrap();
    assert_eq!(t.amount, 10_500);
    assert_eq!(t.grand_total, t.amount);
}

#[test]
fn discount_applies_before_gst_exclusive() {
    let t = compute_bill(&[10_000], Discount::Fixed(2_000), 0, &exclusive(500)).unwrap();
    assert_eq!(t.amount, 8_000);
    assert_eq!(t.taxable, 8_000);
    assert_eq!(t.gst, 400);
    assert_eq!(t.grand_total, 8_400);

    let t = compute_bill(&[10_000], Discount::PercentBps(1_000), 0, &exclusive(500)).unwrap();
    assert_eq!(t.discount, 1_000);
    assert_eq!(t.gst, 450);
    assert_eq!(t.grand_total, 9_450);
}

#[test]
fn discount_applies_before_gst_inclusive() {
    let t = compute_bill(&[10_500], Discount::Fixed(2_100), 0, &inclusive(500)).unwrap();
    assert_eq!(t.amount, 8_400);
    assert_eq!(t.grand_total, 8_400);
    assert_eq!(t.gst, 400);
    assert_eq!(t.taxable, 8_000);
}

#[test]
fn adjustments_apply_before_gst() {
    let t = compute_bill(&[10_000], Discount::Fixed(1_000), 500, &exclusive(500)).unwrap();
    assert_eq!(t.amount, 9_500);
    assert_eq!(t.gst, 475);
    assert_eq!(t.grand_total, 9_975);
}

#[test]
fn half_up_rounding_in_paise() {
    // Exactly half rounds up.
    let t = compute_bill(&[10_030], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.gst, 502); // 501.5
    // Below half rounds down.
    let t = compute_bill(&[10_029], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.gst, 501); // 501.45
    // Above half rounds up.
    let t = compute_bill(&[10_039], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.gst, 502); // 501.95

    // Inclusive, exactly half: 14 * 1_200 / 11_200 = 1.5 -> 2
    let t = compute_bill(&[14], Discount::None, 0, &inclusive(1_200)).unwrap();
    assert_eq!(t.gst, 2);
    assert_eq!(t.taxable, 12);
    // 10_510 * 500 / 10_500 = 500.48 -> 500
    let t = compute_bill(&[10_510], Discount::None, 0, &inclusive(500)).unwrap();
    assert_eq!(t.gst, 500);
    // 2_101 * 1_800 / 11_800 = 320.49 -> 320 ; 2_104 -> 320.95 -> 321
    let t = compute_bill(&[2_101], Discount::None, 0, &inclusive(1_800)).unwrap();
    assert_eq!(t.gst, 320);
    let t = compute_bill(&[2_104], Discount::None, 0, &inclusive(1_800)).unwrap();
    assert_eq!(t.gst, 321);

    // Percent discount: 333 * 15% = 49.95 -> 50 ; 330 * 15% = 49.5 -> 50 ; 329 * 15% = 49.35 -> 49
    let t = compute_bill(&[333], Discount::PercentBps(1_500), 0, &exclusive(0)).unwrap();
    assert_eq!(t.discount, 50);
    let t = compute_bill(&[330], Discount::PercentBps(1_500), 0, &exclusive(0)).unwrap();
    assert_eq!(t.discount, 50);
    let t = compute_bill(&[329], Discount::PercentBps(1_500), 0, &exclusive(0)).unwrap();
    assert_eq!(t.discount, 49);
}

#[test]
fn null_gst_mode_is_rejected() {
    let config = GstConfig::regular(None, 500, true);
    assert_eq!(
        compute_bill(&[10_000], Discount::None, 0, &config),
        Err(GstError::GstModeNotChosen)
    );
}

#[test]
fn composition_and_unregistered_charge_no_gst() {
    for registration in [GstRegistration::Composition, GstRegistration::Unregistered] {
        // Mode and rate are ignored, and a missing mode is fine.
        for mode in [None, Some(GstPriceMode::TaxExclusive), Some(GstPriceMode::TaxInclusive)] {
            let config = GstConfig {
                registration,
                mode,
                rate_bps: 500,
                split_cgst_sgst: true,
                round_off: false,
            };
            let t = compute_bill(&[10_000, 500], Discount::Fixed(1_000), 0, &config).unwrap();
            assert_eq!(t.tax_mode, TaxMode::NoGst);
            assert_eq!(t.gst_rate_bps, 0);
            assert_eq!(t.gst, 0);
            assert_eq!((t.cgst, t.sgst), (None, None));
            assert_eq!(t.amount, 9_500);
            assert_eq!(t.taxable, 9_500);
            assert_eq!(t.grand_total, 9_500);
        }
    }
}

#[test]
fn round_off_rounds_grand_total_half_up_to_the_rupee() {
    // 28_050 + 1_403 GST = 29_453 -> 29_500 (+47).
    let t = compute_bill(&[24_000, 4_050], Discount::None, 0, &with_round_off(exclusive(500))).unwrap();
    assert_eq!(t.gst, 1_403);
    assert_eq!((t.cgst, t.sgst), (Some(701), Some(702)));
    assert_eq!(t.round_off, 47);
    assert_eq!(t.grand_total, 29_500);
    assert_eq!(t.taxable + t.gst + t.round_off, t.grand_total);

    // 10_029 + 501 = 10_530 -> 10_500 (-30); exactly 50 paise rounds up.
    let t = compute_bill(&[10_029], Discount::None, 0, &with_round_off(exclusive(500))).unwrap();
    assert_eq!((t.round_off, t.grand_total), (-30, 10_500));
    let t = compute_bill(&[10_050], Discount::None, 0, &with_round_off(exclusive(0))).unwrap();
    assert_eq!((t.round_off, t.grand_total), (50, 10_100));
    let t = compute_bill(&[10_049], Discount::None, 0, &with_round_off(exclusive(0))).unwrap();
    assert_eq!((t.round_off, t.grand_total), (-49, 10_000));

    // Inclusive: GST is still extracted from the amount; only the payable total rounds.
    let t = compute_bill(&[10_510], Discount::None, 0, &with_round_off(inclusive(500))).unwrap();
    assert_eq!((t.gst, t.taxable), (500, 10_010));
    assert_eq!((t.round_off, t.grand_total), (-10, 10_500));

    // No-GST restaurants round too.
    let config = GstConfig {
        registration: GstRegistration::Composition,
        mode: None,
        rate_bps: 0,
        split_cgst_sgst: false,
        round_off: true,
    };
    let t = compute_bill(&[9_975], Discount::None, 0, &config).unwrap();
    assert_eq!((t.round_off, t.grand_total), (25, 10_000));
}

#[test]
fn round_off_off_leaves_totals_unchanged() {
    let t = compute_bill(&[24_000, 4_050], Discount::None, 0, &exclusive(500)).unwrap();
    assert_eq!(t.round_off, 0);
    assert_eq!(t.grand_total, 29_453);
}

#[test]
fn aggregator_sale_adds_no_restaurant_gst() {
    let t = aggregator_sale_totals(45_000).unwrap();
    assert_eq!(t.tax_mode, TaxMode::AggregatorEco);
    assert_eq!(t.gst_rate_bps, 0);
    assert_eq!(t.gst, 0);
    assert_eq!(t.grand_total, 45_000);
    assert_eq!(t.taxable, 45_000);
}
