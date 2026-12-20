fn main() -> anyhow::Result<std::process::ExitCode> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let code = voice_drop::delivery::probe(&args)?;
    Ok(std::process::ExitCode::from(code as u8))
}
