use super::{ReadError, unavailable};
use crate::{
    monitor::{HitRate, Metrics},
    pricing::{Decimal, Tokens},
};

pub(super) struct Usage {
    pub tokens: Tokens,
    pub known: Option<u64>,
    pub complete: bool,
    pub hit: Option<(u64, u64)>,
    pub cost: Option<Decimal>,
    pub generation: Option<u64>,
}
impl Usage {
    pub fn new(
        tokens: Tokens,
        cost: Option<Decimal>,
        generation: Option<u64>,
    ) -> Result<Self, ReadError> {
        let tokens = tokens.normalized().map_err(unavailable)?;
        let (total, complete) = tokens.known_total().map_err(unavailable)?;
        let known = [
            tokens.total_input,
            tokens.new_input,
            tokens.output,
            tokens.cache_read,
            tokens.cache_write,
        ]
        .iter()
        .any(Option::is_some)
        .then_some(total);
        let hit = tokens.cache_ratio_parts().map_err(unavailable)?;
        Ok(Self {
            tokens,
            known,
            complete,
            hit,
            cost,
            generation,
        })
    }
}

#[derive(Default)]
pub(super) struct Hits {
    read: u128,
    input: u128,
    samples: u32,
}
impl Hits {
    pub fn add(&mut self, parts: Option<(u64, u64)>) {
        if let Some((read, input)) = parts {
            self.read += u128::from(read);
            self.input += u128::from(input);
            self.samples += 1;
        }
    }
    pub fn rate(self) -> HitRate {
        HitRate {
            read: self.read.to_string(),
            input: self.input.to_string(),
            samples: self.samples,
            percent: (self.input != 0).then(|| self.read as f64 * 100.0 / self.input as f64),
        }
    }
}

#[derive(Default)]
pub(super) struct Totals {
    pub records: u32,
    known: Option<u128>,
    incomplete: u32,
    new_input: Option<u128>,
    output: Option<u128>,
    read: Option<u128>,
    write: Option<u128>,
    hits: Hits,
    timed_output: u128,
    elapsed: u128,
    samples: u32,
    cost: Option<Decimal>,
    priced: u32,
}
impl Totals {
    pub fn add(&mut self, usage: &Usage) -> Result<(), ReadError> {
        self.records = self
            .records
            .checked_add(1)
            .ok_or(ReadError::LedgerUnavailable)?;
        self.incomplete += u32::from(!usage.complete);
        let tokens = &usage.tokens;
        // At most u32::MAX observations of u64 each fit into u128.
        for (sum, value) in [
            (&mut self.known, usage.known),
            (&mut self.output, tokens.output),
            (&mut self.new_input, tokens.new_input),
            (&mut self.read, tokens.cache_read),
            (&mut self.write, tokens.cache_write),
        ] {
            if let Some(value) = value {
                *sum.get_or_insert(0) += u128::from(value);
            }
        }
        if let Some(cost) = usage.cost {
            self.cost = Some(
                self.cost
                    .unwrap_or(Decimal::ZERO)
                    .add(cost)
                    .map_err(unavailable)?,
            );
            self.priced += 1;
        }
        self.hits.add(usage.hit);
        if let Some((output, ms)) =
            crate::recent::generation_sample(tokens.output, usage.generation)
        {
            self.timed_output += u128::from(output);
            self.elapsed += u128::from(ms);
            self.samples += 1;
        }
        Ok(())
    }
    pub fn metrics(self) -> Metrics {
        let render = |value: u128| value.to_string();
        Metrics {
            records: self.records,
            known_tokens: self.known.map(render),
            incomplete_token_records: self.incomplete,
            new_input: self.new_input.map(render),
            output: self.output.map(render),
            cache_read: self.read.map(render),
            cache_write: self.write.map(render),
            hit: self.hits.rate(),
            known_cost_usd: self.cost.map(Decimal::render),
            priced_records: self.priced,
            speed_samples: self.samples,
            average_tok_s: (self.samples > 0)
                .then(|| self.timed_output as f64 * 1000.0 / self.elapsed as f64),
            estimated: false,
        }
    }
}
