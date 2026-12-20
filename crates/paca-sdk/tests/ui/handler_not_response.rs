use paca::{App, Context};

struct NotAResponse;

async fn returns_struct(_ctx: Context) -> NotAResponse {
    NotAResponse
}

fn main() {
    let _ = App::new().get("/", returns_struct);
}
