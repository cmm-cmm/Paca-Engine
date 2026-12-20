use paca::{App, Context};

struct Db;
struct Cache;

async fn wants_cache(_ctx: Context<Cache>) -> &'static str {
    "no"
}

fn main() {
    let _ = App::with_state(Db).get("/", wants_cache);
}
