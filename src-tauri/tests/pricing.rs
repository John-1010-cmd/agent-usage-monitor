use agent_usage_monitor::pricing::{Price, Tokens};

fn inclusive_usage() -> Tokens {
    Tokens {
        new_input: None,
        cache_read: Some(400),
        cache_write: Some(50),
        output: Some(20),
        total_input: Some(550),
    }
}

#[test]
fn inclusive_input_derives_only_new_input() {
    let reported = inclusive_usage();
    let normalized = reported.normalized().unwrap();
    assert_eq!(normalized.new_input, Some(100));
    assert_eq!(normalized.cache_read, Some(400));
    assert_eq!(normalized.cache_write, Some(50));
    assert_eq!(normalized.output, Some(20));
    assert_eq!(normalized.total_input, Some(550));
    assert_eq!(normalized.normalized().unwrap().new_input, Some(100));
}

#[test]
fn inclusive_input_and_output_count_once() {
    assert_eq!(inclusive_usage().known_total().unwrap(), (570, true));
}

#[test]
fn independent_buckets_count_known_tokens_and_signal_missing_data() {
    let cache_only = Tokens {
        new_input: Some(0),
        cache_read: Some(8),
        cache_write: Some(0),
        output: Some(0),
        total_input: None,
    };
    assert_eq!(cache_only.normalized().unwrap(), cache_only);
    assert_eq!(cache_only.known_total().unwrap(), (8, true));
    let output_only = Tokens {
        output: Some(1),
        ..Tokens::default()
    };
    assert_eq!(output_only.known_total().unwrap(), (1, false));
}

#[test]
fn cache_ratio_uses_only_same_sample_known_numerator_and_denominator() {
    assert_eq!(
        inclusive_usage().cache_ratio_parts().unwrap(),
        Some((400, 550))
    );
    let independent = Tokens {
        new_input: Some(0),
        cache_read: Some(8),
        cache_write: Some(0),
        ..Tokens::default()
    };
    assert_eq!(independent.cache_ratio_parts().unwrap(), Some((8, 8)));
    let total_only = Tokens {
        total_input: Some(550),
        output: Some(20),
        ..Tokens::default()
    };
    assert_eq!(total_only.known_total().unwrap(), (570, true));
    assert_eq!(total_only.normalized().unwrap(), total_only);
    assert_eq!(total_only.cache_ratio_parts().unwrap(), None);
    let known_zero_read = Tokens {
        cache_read: Some(0),
        ..total_only
    };
    assert_eq!(known_zero_read.cache_ratio_parts().unwrap(), Some((0, 550)));
    let unknown_denominator = Tokens {
        cache_write: None,
        ..independent
    };
    assert_eq!(unknown_denominator.cache_ratio_parts().unwrap(), None);
    let zero_input = Tokens {
        total_input: Some(0),
        cache_read: Some(0),
        ..Tokens::default()
    };
    assert_eq!(zero_input.cache_ratio_parts().unwrap(), None);
}

#[test]
fn only_trusted_total_input_bounds_the_known_input_buckets() {
    let read_above_total = Tokens {
        total_input: Some(7),
        cache_read: Some(8),
        ..Tokens::default()
    };
    assert!(read_above_total.normalized().is_err());
    assert!(read_above_total.known_total().is_err());
    assert!(read_above_total.cache_ratio_parts().is_err());
    for (total, read, write) in [
        (7, None, Some(8)),
        (7, Some(4), Some(4)),
        (u64::MAX, Some(u64::MAX), Some(1)),
    ] {
        let invalid = Tokens {
            total_input: Some(total),
            cache_read: read,
            cache_write: write,
            ..Tokens::default()
        };
        assert!(invalid.normalized().is_err(), "{invalid:?}");
    }
    let inconsistent_split = Tokens {
        new_input: Some(99),
        ..inclusive_usage()
    };
    assert!(inconsistent_split.normalized().is_err());
    let partial_split = Tokens {
        total_input: Some(9),
        new_input: Some(2),
        cache_read: Some(8),
        ..Tokens::default()
    };
    assert!(partial_split.normalized().is_err());
    let at_upper_bound = Tokens {
        total_input: Some(8),
        ..read_above_total
    };
    assert_eq!(at_upper_bound.normalized().unwrap(), at_upper_bound);

    let overflowing_total = Tokens {
        new_input: Some(u64::MAX),
        cache_read: Some(1),
        cache_write: Some(0),
        ..Tokens::default()
    };
    assert!(overflowing_total.known_total().is_err());
    assert!(overflowing_total.cache_ratio_parts().is_err());
    let overflowing_with_output = Tokens {
        total_input: Some(u64::MAX),
        output: Some(1),
        ..Tokens::default()
    };
    assert!(overflowing_with_output.known_total().is_err());
}

fn list_price() -> Price {
    Price {
        version: "sample-v1".into(),
        price_key: "sample-model".into(),
        rates: ["2", "0.2", "2.5", "10"].map(String::from),
        multiplier: "1".into(),
    }
}

#[test]
fn inclusive_fixture_prices_each_bucket_exactly() {
    let charge = list_price().estimate(&inclusive_usage()).unwrap().unwrap();
    assert_eq!(
        charge.components,
        ["0.0002", "0.00008", "0.000125", "0.0002"]
    );
    assert_eq!(charge.total, "0.000605");
}

#[test]
fn absent_token_buckets_are_not_free_or_estimated_from_total() {
    let total_only = Tokens {
        output: Some(20),
        total_input: Some(550),
        ..Tokens::default()
    };
    let restored: Tokens =
        serde_json::from_str(&serde_json::to_string(&total_only).unwrap()).unwrap();
    assert_eq!(restored, total_only);
    assert_eq!(restored.known_total().unwrap(), (570, true));
    assert_eq!(restored.cache_ratio_parts().unwrap(), None);
    assert_eq!(list_price().estimate(&restored).unwrap(), None);

    let cache_only = Tokens {
        new_input: Some(0),
        cache_read: Some(8),
        cache_write: Some(0),
        output: Some(0),
        ..Tokens::default()
    };
    let restored: Tokens =
        serde_json::from_str(&serde_json::to_string(&cache_only).unwrap()).unwrap();
    assert_eq!(restored, cache_only);
    let charge = list_price().estimate(&restored).unwrap().unwrap();
    assert_eq!(charge.components, ["0", "0.0000016", "0", "0"]);
    assert_eq!(charge.total, "0.0000016");
}

#[test]
fn tiny_exact_charge_never_rounds_to_zero() {
    let price = Price {
        rates: ["0.000000000000000007", "0.2", "2.5", "10"].map(String::from),
        ..list_price()
    };
    let one_input = Tokens {
        new_input: Some(1),
        cache_read: Some(0),
        cache_write: Some(0),
        output: Some(0),
        ..Tokens::default()
    };
    let charge = price.estimate(&one_input).unwrap().unwrap();
    let amount = "0.000000000000000000000007";
    assert_eq!(charge.components, [amount, "0", "0", "0"]);
    assert_eq!(charge.total, amount);
}

#[test]
fn decimal_multiplier_applies_to_each_component_and_total_exactly() {
    let price = Price {
        rates: ["0002.0000", "0.200", "2.500", "010.0"].map(String::from),
        multiplier: "0.1250".into(),
        ..list_price()
    };
    let charge = price.estimate(&inclusive_usage()).unwrap().unwrap();
    assert_eq!(
        charge.components,
        ["0.000025", "0.00001", "0.000015625", "0.000025"]
    );
    assert_eq!(charge.total, "0.000075625");
}

#[test]
fn explicit_zero_price_is_a_known_charge_not_a_missing_estimate() {
    let free = Price {
        rates: ["0", "0.000", "00.00", "0"].map(String::from),
        ..list_price()
    };
    let charge = free.estimate(&inclusive_usage()).unwrap().unwrap();
    assert_eq!(charge.components, ["0", "0", "0", "0"]);
    assert_eq!(charge.total, "0");
    assert_eq!(free.estimate(&Tokens::default()).unwrap(), None);

    let no_multiplier_charge = Price {
        multiplier: "0.0".into(),
        ..list_price()
    };
    let charge = no_multiplier_charge
        .estimate(&inclusive_usage())
        .unwrap()
        .unwrap();
    assert_eq!(charge.total, "0");
}

#[test]
fn invalid_rate_or_multiplier_is_not_a_decimal_price() {
    for bad in [
        "+1", "-0", "-1", "", "NaN", "inf", "1e-6", " 1", "1,2", ".1", "1.", "1.2.3", "１",
    ] {
        let mut bad_rate = list_price();
        bad_rate.rates[2] = bad.into();
        assert!(
            bad_rate.estimate(&inclusive_usage()).is_err(),
            "rate {bad:?}"
        );

        let bad_multiplier = Price {
            multiplier: bad.into(),
            ..list_price()
        };
        assert!(
            bad_multiplier.estimate(&inclusive_usage()).is_err(),
            "multiplier {bad:?}"
        );
    }
}

#[test]
fn unrepresentable_prices_or_amounts_return_errors_without_rounding() {
    let mut price = list_price();
    price.rates[0] = "340282366920938463463374607431768211456".into();
    assert!(price.estimate(&Tokens::default()).is_err());

    let one_each = Tokens {
        new_input: Some(1),
        cache_read: Some(1),
        cache_write: Some(0),
        output: Some(0),
        ..Tokens::default()
    };
    price.rates[0] = format!("0.{}1", "0".repeat(38));
    assert!(price.estimate(&one_each).is_err());
    price.rates[0] = format!("0.{}1", "0".repeat(32));
    assert!(price.estimate(&one_each).is_err());

    let large_rate = "200000000000000000000000000000000000001";
    price.rates = [large_rate, "0", "0", "0"].map(String::from);
    let two_input = Tokens {
        new_input: Some(2),
        ..one_each.clone()
    };
    assert!(price.estimate(&two_input).is_err());
    assert!(price.estimate(&one_each).unwrap().is_some());
    price.rates[1] = large_rate.into();
    assert!(price.estimate(&one_each).is_err());
}
