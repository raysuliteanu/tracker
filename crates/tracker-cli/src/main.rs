fn main() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    #[test]
    fn error_context_is_readable() {
        let result: Result<(), std::io::Error> =
            Err(std::io::Error::other("configuration is unavailable"));
        let error = result
            .context("load tracker configuration")
            .expect_err("the sample error must exist");

        assert_eq!(
            format!("{error:#}"),
            "load tracker configuration: configuration is unavailable"
        );
    }
}
