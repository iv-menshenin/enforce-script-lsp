mod cache;
mod index;
mod lexer;
mod layout;
mod lint;
mod lsp;
mod non_moddable;
mod parser;
mod perf_log;
mod semantic;
mod utils;
mod workspace;

use tokio::main as tokio_main;

#[tokio_main]
async fn main() {
    lsp::start_server().await;
}
