fn main() -> Result<(), Box<dyn std::error::Error>> {
    prismlink_host_bin::run_host_cli(std::env::args_os())
}
