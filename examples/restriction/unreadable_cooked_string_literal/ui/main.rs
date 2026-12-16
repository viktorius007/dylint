// run-rustfix
// rustfix-only-machine-applicable

fn main() {
    println!("fn main() {{\n    println!(\"Hello, world!\");\n}}");

    let _ = "newline\n, quote \", and backslash \\";

    let _ = "zero quote \" hashes";
    let _ = "one quote #\" hash to the left";
    let _ = "one quote \"# hash to the right";
    let _ = "two quote ##\" hashes to the left";
    let _ = "two quote \"## hashes to the right";

    // negative tests

    let _ = "\n newline at beginning";
    let _ = "newline at end \n";

    let _ = "\" quote at beginning";
    let _ = "quote at end \"";

    let _ = "escaped char (\x41) that is not \n, \", or \\";

    let _ = "a space ends the first line \nof the raw form";

    let settings = "env.no-default-remove = true";
    let _ = format!("roots = ['inner']\n{settings}");
    let _ = matches!(settings, "first\nsecond");
    let _ = format!(concat!("first\n", "{settings}"), settings = settings);
}
