pub fn calculate() -> i32 {
    1
}

#[cfg(test)]
mod tests {
    #[test]
    fn calculate_returns_expected_value() {
        assert_eq!(super::calculate(), 42);
    }
}
