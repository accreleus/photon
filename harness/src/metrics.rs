use quasar_client_core::media_candidate::{MeasurementSource, MetricName, MetricSample};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Distribution {
    pub count: usize,
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricDistribution {
    pub name: MetricName,
    pub source: MeasurementSource,
    pub distribution: Distribution,
}

pub fn summarize(samples: &[MetricSample]) -> Vec<MetricDistribution> {
    let mut grouped: BTreeMap<(MetricName, MeasurementSource), Vec<f64>> = BTreeMap::new();
    for sample in samples {
        if sample.value.is_finite() {
            grouped
                .entry((sample.name, sample.source))
                .or_default()
                .push(sample.value);
        }
    }
    grouped
        .into_iter()
        .filter_map(|((name, source), mut values)| {
            values.sort_by(f64::total_cmp);
            (!values.is_empty()).then(|| MetricDistribution {
                name,
                source,
                distribution: Distribution {
                    count: values.len(),
                    min: values[0],
                    p50: percentile(&values, 0.50),
                    p95: percentile(&values, 0.95),
                    p99: percentile(&values, 0.99),
                    max: values[values.len() - 1],
                },
            })
        })
        .collect()
}

fn percentile(sorted: &[f64], percentile: f64) -> f64 {
    let rank = percentile * (sorted.len().saturating_sub(1) as f64);
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let weight = rank - lower as f64;
        sorted[lower] * (1.0 - weight) + sorted[upper] * weight
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_tail_percentiles_without_discarding_samples() {
        let samples: Vec<_> = (1..=100)
            .map(|value| MetricSample {
                name: MetricName::DecodeMs,
                source: MeasurementSource::CandidateInternal,
                observed_at_ns: value,
                value: value as f64,
            })
            .collect();
        let summary = summarize(&samples);
        assert_eq!(summary[0].distribution.count, 100);
        assert_eq!(summary[0].distribution.p50, 50.5);
        assert!(summary[0].distribution.p95 > 95.0);
        assert!(summary[0].distribution.p99 > 99.0);
    }
}
