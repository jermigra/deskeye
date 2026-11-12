pub(super) fn weighted_median(values: &[(f64, f64)]) -> Option<f64> {
    let mut sorted: Vec<_> = values
        .iter()
        .copied()
        .filter(|(value, weight)| value.is_finite() && weight.is_finite() && *weight > 0.0)
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|left, right| left.0.total_cmp(&right.0));
    let total_weight = sorted.iter().map(|(_, weight)| *weight).sum::<f64>();
    if !total_weight.is_finite() || total_weight <= 0.0 {
        return None;
    }

    let half_weight = total_weight / 2.0;
    let mut cumulative_weight = 0.0;
    for (index, (value, weight)) in sorted.iter().enumerate() {
        cumulative_weight += weight;
        if cumulative_weight > half_weight {
            return Some(*value);
        }
        if (cumulative_weight - half_weight).abs() <= f64::EPSILON * total_weight.max(1.0) {
            let next_value = sorted
                .iter()
                .skip(index + 1)
                .find(|(_, next_weight)| *next_weight > 0.0)
                .map(|(next_value, _)| *next_value)
                .unwrap_or(*value);
            return Some((*value + next_value) / 2.0);
        }
    }
    sorted.last().map(|(value, _)| *value)
}

pub(super) fn median(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite());
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}
