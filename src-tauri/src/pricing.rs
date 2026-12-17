use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub new_input: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub output: Option<u64>,
    /// Full input count, only when known to include both cache buckets.
    pub total_input: Option<u64>,
}

impl Tokens {
    pub fn normalized(&self) -> Result<Tokens, String> {
        let mut normalized = self.clone();
        let Some(total) = self.total_input else {
            return Ok(normalized);
        };
        let remaining = [self.cache_read, self.cache_write]
            .into_iter()
            .flatten()
            .try_fold(total, |remaining, cache| {
                remaining
                    .checked_sub(cache)
                    .ok_or("cache tokens exceed total input")
            })?;
        let caches_known = self.cache_read.is_some() && self.cache_write.is_some();
        match self.new_input {
            Some(new) if new > remaining || (caches_known && new != remaining) => {
                return Err("input buckets conflict with total input".into());
            }
            None if caches_known => normalized.new_input = Some(remaining),
            _ => {}
        }
        Ok(normalized)
    }

    pub fn known_total(&self) -> Result<(u64, bool), String> {
        let tokens = self.normalized()?;
        if let Some(input) = tokens.total_input {
            let total = input
                .checked_add(tokens.output.unwrap_or(0))
                .ok_or("total tokens overflow u64")?;
            return Ok((total, tokens.output.is_some()));
        }
        let buckets = tokens.buckets();
        let total = buckets
            .into_iter()
            .flatten()
            .try_fold(0_u64, |sum, count| {
                sum.checked_add(count).ok_or("total tokens overflow u64")
            })?;
        Ok((total, buckets.iter().all(Option::is_some)))
    }

    pub fn cache_ratio_parts(&self) -> Result<Option<(u64, u64)>, String> {
        let tokens = self.normalized()?;
        let Some(read) = tokens.cache_read else {
            return Ok(None);
        };
        let input = match (tokens.total_input, tokens.new_input, tokens.cache_write) {
            (Some(total), _, _) => total,
            (None, Some(new), Some(write)) => new
                .checked_add(read)
                .and_then(|sum| sum.checked_add(write))
                .ok_or("input tokens overflow u64")?,
            _ => return Ok(None),
        };
        Ok((input != 0).then_some((read, input)))
    }

    fn buckets(&self) -> [Option<u64>; 4] {
        [
            self.new_input,
            self.cache_read,
            self.cache_write,
            self.output,
        ]
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Price {
    pub version: String,
    pub price_key: String,
    /// USD per million tokens: new input, cache read, cache write, output.
    pub rates: [String; 4],
    pub multiplier: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Charge {
    pub components: [String; 4],
    pub total: String,
}

impl Price {
    pub(crate) fn validate_decimal(value: &str) -> Result<(), &'static str> {
        Decimal::parse(value).map(|_| ())
    }

    /// Returns `None` when a token bucket is unknown. Prices and multipliers are
    /// unsigned decimal strings; arithmetic is exact within checked `u128`
    /// coefficients and 38 decimal places, and errors beyond those bounds.
    pub fn estimate(&self, tokens: &Tokens) -> Result<Option<Charge>, String> {
        let tokens = tokens.normalized()?;
        let multiplier = Decimal::parse(&self.multiplier)
            .map_err(|error| format!("invalid multiplier: {error}"))?;
        let mut rates = [Decimal::ZERO; 4];
        for (index, (rate, text)) in rates.iter_mut().zip(&self.rates).enumerate() {
            *rate =
                Decimal::parse(text).map_err(|error| format!("invalid rate {index}: {error}"))?;
        }
        let [Some(new), Some(read), Some(write), Some(output)] = tokens.buckets() else {
            return Ok(None);
        };
        let mut total = Decimal::ZERO;
        let mut components = [Decimal::ZERO; 4];
        for (index, (rate, count)) in rates
            .into_iter()
            .zip([new, read, write, output])
            .enumerate()
        {
            let cost = rate.cost(count, multiplier)?;
            total = total.add(cost)?;
            components[index] = cost;
        }
        Ok(Some(Charge {
            components: components.map(Decimal::render),
            total: total.render(),
        }))
    }
}

const MAX_DECIMAL_PLACES: u32 = 38;
const PER_MILLION_PLACES: u32 = 6;
const DECIMAL_OVERFLOW: &str = "decimal coefficient overflow";

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Decimal {
    coefficient: u128,
    scale: u32,
}

impl Decimal {
    pub(crate) const ZERO: Self = Self {
        coefficient: 0,
        scale: 0,
    };

    fn new(mut coefficient: u128, mut scale: u32) -> Result<Self, &'static str> {
        while scale > 0 && coefficient.is_multiple_of(10) {
            coefficient /= 10;
            scale -= 1;
        }
        if scale > MAX_DECIMAL_PLACES {
            return Err("decimal precision exceeds supported scale");
        }
        Ok(Self { coefficient, scale })
    }

    pub(crate) fn parse(text: &str) -> Result<Self, &'static str> {
        let invalid = "expected unsigned decimal digits with an optional fractional part";
        let (whole, fraction) = match text.split_once('.') {
            Some((_, "")) => return Err(invalid),
            Some(parts) => parts,
            None => (text, ""),
        };
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|byte| byte.is_ascii_digit())
        {
            return Err(invalid);
        }
        let fraction = fraction.trim_end_matches('0');
        let scale = u32::try_from(fraction.len()).map_err(|_| "decimal scale overflow")?;
        let coefficient =
            whole
                .bytes()
                .chain(fraction.bytes())
                .try_fold(0_u128, |coefficient, digit| {
                    coefficient
                        .checked_mul(10)
                        .and_then(|shifted| shifted.checked_add(u128::from(digit - b'0')))
                        .ok_or(DECIMAL_OVERFLOW)
                })?;
        Self::new(coefficient, scale)
    }

    fn cost(self, count: u64, multiplier: Self) -> Result<Self, &'static str> {
        if count == 0 || self.coefficient == 0 || multiplier.coefficient == 0 {
            return Ok(Self::ZERO);
        }
        let coefficient = self
            .coefficient
            .checked_mul(u128::from(count))
            .and_then(|amount| amount.checked_mul(multiplier.coefficient))
            .ok_or(DECIMAL_OVERFLOW)?;
        Self::new(
            coefficient,
            self.scale + multiplier.scale + PER_MILLION_PLACES,
        )
    }

    pub(crate) fn add(self, other: Self) -> Result<Self, &'static str> {
        let scale = self.scale.max(other.scale);
        let left = self.at_scale(scale)?;
        let right = other.at_scale(scale)?;
        Self::new(left.checked_add(right).ok_or(DECIMAL_OVERFLOW)?, scale)
    }

    fn at_scale(self, scale: u32) -> Result<u128, &'static str> {
        let factor = 10_u128
            .checked_pow(scale - self.scale)
            .ok_or(DECIMAL_OVERFLOW)?;
        self.coefficient.checked_mul(factor).ok_or(DECIMAL_OVERFLOW)
    }

    pub(crate) fn render(self) -> String {
        let digits = self.coefficient.to_string();
        let scale = self.scale as usize;
        if scale == 0 {
            digits
        } else if scale >= digits.len() {
            format!("0.{}{digits}", "0".repeat(scale - digits.len()))
        } else {
            let (whole, fraction) = digits.split_at(digits.len() - scale);
            format!("{whole}.{fraction}")
        }
    }
}
