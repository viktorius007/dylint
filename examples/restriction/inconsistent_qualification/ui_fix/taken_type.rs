// aux-build: qualification_sqlite.rs

extern crate qualification_sqlite;

use qualification_sqlite::Connection;

fn signature(result: qualification_sqlite::Result<u8>) -> qualification_sqlite::Result<u8> {
    result
}

fn bound()
where
    qualification_sqlite::Result<u8>: Sized,
{
}

trait Tag {}
impl Tag for qualification_sqlite::Result<u8> {}

macro_rules! check {
    ($value:expr) => {
        let _ = $value;
    };
}

fn main() {
    let _ = Connection;
    let result: qualification_sqlite::Result<u8> = Ok(1);
    let _ = signature(result);
    bound();
    let qualification_sqlite::Result::Ok(_) = result else {
        return;
    };
    check!(
        [Ok(1)]
            .into_iter()
            .collect::<qualification_sqlite::Result<Vec<u8>>>()
    );
}
