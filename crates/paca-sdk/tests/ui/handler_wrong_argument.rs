use paca::App;

async fn takes_string(_s: String) -> &'static str {
    "no"
}

fn main() {
    let _ = App::new().get("/", takes_string);
}
