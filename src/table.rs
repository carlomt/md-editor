//! Column widths for tables drawn in the formatted view.

/// Splits `available` among the columns.
///
/// `natural` is the width of each column without wrapping, `minimum` that of
/// its longest word. Columns are only as wide as they need to be; when they do
/// not fit, the space beyond the minimum goes to those with more text.
pub fn column_widths(natural: &[f64], minimum: &[f64], available: f64) -> Vec<f64> {
    let wanted: f64 = natural.iter().sum();
    if wanted <= available {
        return natural.to_vec();
    }
    let least: f64 = minimum.iter().sum();
    if least >= available {
        return minimum.iter().map(|m| m * available / least).collect();
    }
    let share = (available - least) / (wanted - least);
    natural
        .iter()
        .zip(minimum)
        .map(|(n, m)| m + (n - m) * share)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        let min = [20.0, 20.0];
        assert_eq!(column_widths(&[50.0, 30.0], &min, 100.0), [50.0, 30.0]);
        assert_eq!(column_widths(&[20.0, 180.0], &min, 100.0), [20.0, 80.0]);
        assert_eq!(column_widths(&[60.0, 100.0], &min, 100.0), [40.0, 60.0]);
        assert_eq!(
            column_widths(&[90.0, 90.0], &[30.0, 90.0], 60.0),
            [15.0, 45.0]
        );
        assert!(column_widths(&[], &[], 60.0).is_empty());
    }
}
