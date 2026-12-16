// run-rustfix
// rustfix-only-machine-applicable

fn main() {
    let stderr = "err";
    assert_eq!(
        format!("dependency build failed:\n{stderr}"),
        concat!("dependency build failed:", '\n', "err")
    );
    assert_eq!(
        format!("cargo metadata failed:\n{stderr}"),
        concat!("cargo metadata failed:", '\n', "err")
    );
    assert_eq!("a\nb ", concat!("a", '\n', "b "));
    assert_eq!(
        "https://example.com/a\nb",
        concat!("https://example.com/a", '\n', "b")
    );
    assert_eq!("bad\nname", concat!("bad", '\n', "name"));
    assert_eq!("bad\ntoken", concat!("bad", '\n', "token"));
}
