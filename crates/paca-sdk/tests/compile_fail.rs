//! Handler signature and state type mistakes must not compile (ADR §10).
#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
}
