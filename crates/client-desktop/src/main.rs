fn main() -> Result<(), Box<dyn std::error::Error>> {
    prismlink_client_desktop::run_stream_cli(std::env::args_os())
}
