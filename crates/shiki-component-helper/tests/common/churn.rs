//! A guest whose work costs almost no fuel.
/// Keeps a long list alive and then allocates garbage: every collection
/// copies the list, and none of that is charged.
pub const CHURN: &str = r#"
    (type $n (struct (field i64) (field (ref null $n))))
    (type $wide (struct (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64) (field i64)))
    (global $kept (mut (ref null $n)) (ref.null $n))
    (func (export "f") (local $i i32)
        (loop $l
            (global.set $kept (struct.new $n (i64.const 1) (global.get $kept)))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br_if $l (i32.lt_u (local.get $i) (i32.const 300000))))
        (loop $m (drop (struct.new_default $wide)) (br $m)))"#;

pub const RUN: &str = r#"(func (export "f") (canon lift (core func $i "f")))"#;
