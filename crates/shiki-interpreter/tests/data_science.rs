use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn numpy_image_round_trip_keeps_the_scientific_format_runtime() {
    let program = load(
        r#"
import std.numpy
import std.image

fn main() {
  let a = numpy.array([42.0], [1, 1]).unwrap()
  let im = numpy.to_image(a, image.Gray8).unwrap()
  assert numpy.from_image(im).unwrap() == a
}
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().contains(&"compress"));
    checked.run(&mut vec![]).unwrap();
}

#[test]
fn numpy_views_fft_and_single_channel_images() {
    let source = include_str!("fixtures/ndarray_fft.shiki");
    let program = super::support_extended::load_extended(source, |_| None).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(out, b"ndarray_fft\n");
}

#[test]
fn array_views_broadcast_and_row_major_reshape() {
    assert_eq!(
        run(include_str!("../../../examples/ndarray.shiki")),
        "[-1, 3]\n[3, 2]\n[13, 26, 12, 25, 11, 24]\n"
    );
    run(r#"
import std.numpy as np
fn verify() -> Result[Bool, String] {
  let a = np.array([1.0,2.0,3.0,4.0,5.0,6.0], [2,3])?
  let t = np.transpose(a)?
  assert t.shape == [3,2] && t.strides == [1,3] && !np.contiguous(t)
  assert np.at(t, [2,0])? == 3.0
  let row = np.slice(a, 0, 1, 2, 1)?
  let flat = np.reshape(row, [3])?
  assert flat.offset == 3 && np.values(flat) == [4.0,5.0,6.0]
  assert np.values(np.reshape(t,[6])?) == [1.0,4.0,2.0,5.0,3.0,6.0]
  let s = np.slice(a, 1, 0, 3, 2)?
  assert np.values(s) == [1.0,3.0,4.0,6.0]
  assert np.values(a) == [1.0,2.0,3.0,4.0,5.0,6.0]
  let b = np.array([10.0,20.0],[2,1])?
  assert np.broadcast_to(b,[2,3])?.strides == [1,0]
  assert np.values(np.add(flat,b)?) == [14.0,15.0,16.0,24.0,25.0,26.0]
  let scalar = np.array([3.0],[])?
  assert np.at(scalar,[])? == 3.0
  assert np.values(np.multiply(b, scalar)?) == [30.0,60.0]
  assert np.broadcast_shape([2,1,3], [4,1])? == [2,4,3]
  assert np.broadcast_shape([0],[1])? == [0]
  assert np.values(np.add(np.array([],[0,2])?, scalar)?).is_empty()
  assert np.permute(a,[1,1]).is_err()
  assert np.slice(a,0,0,1,0).is_err()
  assert np.slice(a,0,2,-1,-1).is_err()
  assert np.at(a,[-1,0]).is_err() && np.at(a,[0]).is_err()
  assert np.reshape(a,[5]).is_err()
  assert np.broadcast_to(a,[3]).is_err()
  assert np.add(np.transpose(a)?,a).is_err()
  assert np.array([],[-1,0]).is_err()
  assert np.array([],[65536,65536]).is_err()
  // Issue #220: 1048576 elements (65536 before).
  assert np.broadcast_shape([1,65536],[2,1])? == [2,65536]
  assert np.broadcast_shape([1,1048576],[2,1]).is_err()
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn real_weights_load_and_validate_expected_shape() {
    let bytes = include_bytes!("../../../examples/inference/tiny.safetensors");
    run(&format!(
        r#"
import std.safetensors as st
import std.numpy as np
fn verify() -> Result[Bool, String] {{
  let bytes = {bytes:?}
  let w = st.load(bytes, "output")?
  assert w.dtype == "F32" && w.tensor.shape == [2,4]
  assert np.values(w.tensor) == [-1.0,2.0,0.0,0.0,0.0,-1.0,2.0,0.0]
  assert st.load_as(bytes,"output","F32",[4,2]).is_err()
  assert st.load_as(bytes,"output","F64",[2,4]).is_err()
  assert st.load(bytes, "unknown").is_err()
  assert st.load(bytes.push(0), "output").is_err()
  assert st.load([256], "output").is_err()
  Ok(true)
}}
fn main() {{ assert verify().unwrap_or(false) }}
"#
    ));
}

#[test]
fn dataframes_validate_nulls_names_types_and_row_counts() {
    assert_eq!(
        run(include_str!("../../../examples/dataframe.shiki")),
        "[Some(\"海\"), Some(\"山\")]\n[Some(15), None]\n"
    );
    run(r#"
import std.data as d
fn verify() -> Result[Bool, String] {
  let names = d.Strings(d.series("site", ["A","B","A"]))
  let flags = d.Bools(d.series("good", [true,false,true]))
  let temp = d.Floats(d.nullable("temp", [Some(3.0),None,Some(7.0)]))
  let df = d.frame([names, temp, flags])?
  assert df.rows == 3 && df.schema[1] == d.Field { name: "temp", dtype: "F64", nullable: true }
  assert d.validate(df, df.schema)? == df
  assert d.validate(df, []).is_err()
  assert d.from_json(d.to_json(df)?)? == df
  assert d.from_json("[{\"Floats\":[{\"name\":\"t\",\"nullable\":false,\"values\":[null]}]}]").is_err()
  assert d.from_json("[{\"Ints\":[{\"name\":\"x\",\"nullable\":true,\"values\":[1.25]}]}]").is_err()
  assert d.frame([]).is_err()
  assert d.frame([names,names]).is_err()
  assert d.frame([names,d.Ints(d.series("x",[1]))]).is_err()
  assert d.frame([d.Floats(d.series("x",[(-1.0).sqrt()]))]).is_err()
  assert d.select(df,["temp", "site"])?.schema[0].name == "temp"
  assert d.select(df,["missing"]).is_err() && d.select(df,["temp","temp"]).is_err()
  assert d.floats(df,"site").is_err()
  assert d.bools(df,"good")?.values == [Some(true),Some(false),Some(true)]
  assert d.ints(df,"good").is_err()
  let extremes = d.frame([d.Strings(d.series("k",["x","x"])), d.Floats(d.series("v",[1.0e308,-1.0e308]))])?
  assert d.floats(d.group_mean(extremes,"k","v")?,"v")?.values == [Some(0.0)]
  assert d.filter(df,[true]).is_err()
  assert d.filter(df,[false,false,false])?.rows == 0
  let groups = d.group_mean(df,"site","temp")?
  assert d.strings(groups,"site")?.values == [Some("A"),Some("B")]
  assert d.floats(groups,"temp")?.values == [Some(5.0),None]
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn inner_join_preserves_match_order_and_omits_null_keys() {
    run(r#"
import std.data as d
fn verify() -> Result[Bool, String] {
  let a = d.frame([
    d.Strings(d.nullable("key",[None, Some("x"), Some("x"), Some("z")])),
    d.Floats(d.series("value",[1.0,2.0,3.0,4.0])),
  ])?
  let b = d.frame([
    d.Strings(d.nullable("key",[Some("x"), None, Some("x")])),
    d.Strings(d.series("label",["a","b","c"])),
  ])?
  let j = d.inner_join(a,b,"key")?
  assert j.rows == 4 && j.schema.len() == 3
  assert d.floats(j,"value")?.values == [Some(2.0),Some(2.0),Some(3.0),Some(3.0)]
  assert d.strings(j,"label")?.values == [Some("a"),Some("c"),Some("a"),Some("c")]
  assert d.inner_join(a,a,"key").is_err()
  assert d.inner_join(a,b,"value").is_err()
  // 1025 * 1025 rows exceed both 1025 + 1025 rows and 1048576 cells (ADR 0246).
  let many = d.frame([d.Strings(d.series("key",(0..<1025).map(fn(i: Int) { "x" }).collect()))])?
  assert d.inner_join(many,many,"key") == Err("join exceeds 1048576 rows")
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn longest_token_and_scaled_causal_attention() {
    run(r#"
import std.ai as ai
import std.numpy as np
fn verify() -> Result[Bool, String] {
  let t = ai.tokenizer(["式","語","式語"," "])?
  let ids = ai.encode(t,"式語 式")?
  assert ids == [2,3,0] && ai.decode(t,ids)? == "式語 式"
  assert ai.encode(t,"?").is_err() && ai.decode(t,[-1]).is_err()
  assert ai.tokenizer(["foo","foo"]).is_err() && ai.tokenizer([""]).is_err()
  let q = np.array([1.0,0.0,0.0,1.0],[2,2])?
  let v = np.array([1.0,3.0],[2,1])?
  let masked = np.values(ai.attention(q,q,v,true)?)
  let full = np.values(ai.attention(q,q,v,false)?)
  assert masked[0] == 1.0 && masked[1] == full[1]
  assert (full[0] - 1.6604769013466862).abs() < 1.0e-12
  let large = np.array([1000.0,1000.0],[2,1])?
  assert np.values(ai.attention(large,large,v,false)?) == [2.0,2.0]
  assert ai.attention(q,v,v,false).is_err()
  let bad = np.array([(-1.0).sqrt(),0.0],[2,1])?
  assert ai.attention(q,q,bad,false).is_err()
  assert ai.model(t,q,q).is_err()
  let tokens = ai.tokenizer(["a","b"])?
  let model = ai.model(tokens,q,np.array([0.0,1.0,1.0,0.0],[2,2])?)?
  assert ai.infer(model,[0])? == 1 && ai.infer(model,[1])? == 0
  assert ai.infer(model,[]).is_err() && ai.infer(model,[2]).is_err()
  assert ai.generate(model,"a",2)? == "ba"
  assert ai.generate(model,"a",129).is_err()
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn safetensors_require_a_unique_complete_contiguous_description() {
    fn file(header: &str, data: &[u8]) -> Vec<u8> {
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend(header.as_bytes());
        bytes.extend(data);
        bytes
    }
    let scalar = r#"{"dtype":"F64","shape":[],"data_offsets":[0,8]}"#;
    let valid = format!(r#"{{"x":{scalar},"__metadata__":{{"license":"MIT"}}}}  "#);
    let value = 1.25_f64.to_le_bytes();
    let bytes = file(&valid, &value);
    let mut source = format!(
        r#"
import std.safetensors as st
import std.numpy as np
fn verify() -> Result[Bool, String] {{
  assert np.at(st.load_as({bytes:?}, "x", "F64", [])?, [])? == 1.25
"#
    );
    for header in [
        format!(r#"{{"x":{scalar},"\u0078":{scalar}}}"#),
        format!(r#"{{"x":{scalar},"y":{scalar}}}"#),
        valid.replace("F64", "I64"),
        valid.replace("[0,8]", "[1,8]"),
        valid.replace("[0,8]", "[0,9]"),
        valid.replace("[0,8]", "[0,18446744073709551615]"),
        valid.replace("[]", "[1,2]"),
        valid.replace("[]", "[65536,65536]"),
        valid.replace("[]", "[-1]"),
        valid.replace("[]", "[],\"shape\":[]"),
        valid.replace("\"MIT\"", "123"),
        valid.replace("\"MIT\"", "\"MIT\",\"license\":\"MIT\""),
    ] {
        source.push_str(&format!(
            "assert st.load({:?}, \"x\").is_err()\n",
            file(&header, &value)
        ));
    }
    for bytes in [
        vec![255; 8],
        bytes[..7].to_vec(),
        bytes[..bytes.len() - 1].to_vec(),
        file(&valid, &f64::INFINITY.to_le_bytes()),
        file(&valid, &f64::NAN.to_le_bytes()),
    ] {
        source.push_str(&format!("assert st.load({bytes:?}, \"x\").is_err()\n"));
    }
    source.push_str("Ok(true)\n}\nfn main() { assert verify().unwrap_or(false) }");
    run(&source);
}

#[test]
fn local_names_still_shadow_the_new_builtin_namespace() {
    run("fn main() { let Safetensors = [1]; assert Safetensors.len() == 1 }");
}

#[test]
fn checked_array_math_on_strided_broadcast_and_empty_views() {
    run(r#"
import std.numpy as np
fn verify() -> Result[Unit, String] {
  let a = np.array([1.0,2.0,3.0,4.0,5.0,6.0],[2,3])?
  let r = np.slice(a,1,2,-1,-1)?
  let b = np.broadcast_to(np.array([2.0],[1])?,[3])?
  let inf = 9999.0.exp()
  assert np.values(np.divide(r,b)?) == [1.5,1.0,0.5,3.0,2.5,2.0]
  assert np.values(np.divide(a,np.array([0.0],[])?)?) == [inf,inf,inf,inf,inf,inf]
  assert np.values(np.divide(a,np.array([inf],[])?)?) == [0.0,0.0,0.0,0.0,0.0,0.0]
  assert np.divide(a,np.transpose(a)?).is_err()
  assert np.values(np.matmul(r,np.transpose(a)?)?) == [10.0,28.0,28.0,73.0]
  assert np.values(np.matmul(r,b)?) == [12.0,30.0]
  assert np.values(np.matmul(b,np.transpose(r)?)?) == [12.0,30.0]
  assert np.at(np.matmul(b,b)?,[])? == 12.0
  assert np.matmul(a,a).is_err() && np.matmul(a,np.array([1.0],[])?).is_err()
  let tail = np.sum(np.slice(a,0,1,2,1)?,None)?
  assert tail.shape.len() == 0 && np.at(tail,[])? == 15.0
  assert np.at(np.sum(np.array([3.0],[])?,None)?,[])? == 3.0
  assert np.at(np.sum(np.array([],[0,5])?,None)?,[])? == 0.0
  assert np.at(np.sum(r,None)?,[])? == 21.0
  assert np.at(np.sum(np.array([1.0e16,1.0,-1.0e16],[3])?,None)?,[])? == 0.0
  assert np.at(np.sum(np.array([inf],[])?,None)?,[])? == inf
  assert np.at(np.sum(np.array([1.0e308,1.0e308],[2])?,None)?,[])? == inf
  assert np.values(np.sum(r,Some(0))?) == [9.0,7.0,5.0]
  assert np.values(np.mean(r,Some(-1))?) == [2.0,5.0]
  assert np.values(np.max(r,Some(1))?) == [3.0,6.0]
  assert np.at(np.min(r,None)?,[])? == 1.0
  assert np.at(np.argmax(r,None)?,[])? == 3.0
  assert np.values(np.argmax(b,Some(0))?) == [0.0]
  assert np.sum(a,Some(2)).is_err() && np.max(a,Some(-3)).is_err()
  let cube = np.broadcast_to(np.reshape(b,[1,3,1])?,[2,3,4])?
  assert np.sum(cube,Some(1))?.shape == [2,4]
  assert np.at(np.sum(cube,Some(1))?,[1,2])? == 6.0
  let neg = np.map(r,fn(x: F64) { -x })?
  assert np.values(np.abs(neg)?) == np.values(r)
  assert np.values(np.sqrt(neg)?).iter().all(fn(x) { x.is_nan() })
  assert np.values(np.exp(np.array([1000.0,-1000.0],[2])?)?) == [inf,0.0]
  assert np.values(np.sqrt(np.multiply(a,a)?)?) == np.values(a)
  let z = np.array([],[2,0])?
  assert np.values(np.matmul(z,np.transpose(z)?)?) == [0.0,0.0,0.0,0.0]
  assert np.at(np.sum(z,None)?,[])? == 0.0
  assert np.values(np.sum(z,Some(1))?) == [0.0,0.0]
  assert np.max(z,Some(0))?.size == 0
  assert np.argmax(z,None).is_err() && np.mean(z,Some(1)).is_err()
  assert np.sum(np.array([],[1048576,0,2])?,Some(1)).is_err()
  Ok(())
}
fn main() { assert verify().is_ok() }
"#);
}

/// Issue #1088. Every pair of 20 views, with and without zeros, NaN and
/// infinities, against element reads that do not share the traversal.
#[test]
fn broadcast_arithmetic_matches_scalar_reads() {
    assert_eq!(
        run(include_str!("fixtures/numpy_broadcast.shiki")),
        "Ok(2800)\n"
    );
}

/// The result buffer may start as a copy of an operand. Binary32 lanes
/// must widen on the first write, and the operand must keep its elements.
#[test]
fn arithmetic_widens_binary32_storage_and_keeps_operands() {
    run(r#"
import std.numpy as np
fn verify() -> Result[Unit, String] {
  let a = np.NDArray.from_tensor_f32(Tensor[F32, 2, 2]([0.5, 1.5, 2.5, 3.5]))?
  let threes = np.array([3.0, 3.0, 3.0, 3.0], [2, 2])?
  assert np.values(np.add(a, np.array([0.1], [])?)?) == [0.6, 1.6, 2.6, 3.6]
  assert np.values(np.subtract(np.transpose(a)?, np.array([0.1, 0.1], [2])?)?) == [0.4, 2.4, 1.4, 3.4]
  assert np.values(np.divide(a, threes)?) == [0.5 / 3.0, 1.5 / 3.0, 2.5 / 3.0, 3.5 / 3.0]
  assert np.values(a) == [0.5, 1.5, 2.5, 3.5] && np.values(threes) == [3.0, 3.0, 3.0, 3.0]
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn stable_sort_edit_group_and_nullable_many_to_many_join() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let k = d.Ints(d.nullable("k", [Some(2), None, Some(1), Some(2), Some(3)]))
  let v = d.Ints(d.nullable("v", [Some(7), Some(6), Some(2), Some(3), None]))
  let df = d.frame([k, v])?
  let sorted = d.sort_by(df, "k", true)?
  assert d.ints(sorted, "v")?.values == [None, Some(7), Some(3), Some(2), Some(6)]
  assert d.ints(d.head(d.sort_by(df,"k",false)?,2)?,"v")?.values == [Some(2),Some(7)]
  assert d.row(df,1)? == [d.IntCell(None),d.IntCell(Some(6))]
  assert d.row(df,5).is_err() && d.head(df,-1).is_err()
  assert d.head(df,0)?.rows == 0 && d.head(df,10)? == df
  let labels = d.Strings(d.series("str",["B","A","A","B","A"]))
  let tagged = d.with_column(df,labels)?
  assert d.drop(tagged,"str")? == df && d.drop(df,"none").is_err()
  assert d.ints(d.sort_by(tagged,"str",false)?,"v")?.values == [Some(6),Some(2),None,Some(7),Some(3)]
  let updated = d.with_column(tagged,d.Bools(d.series("str",[true,false,true,false,true])))?
  assert d.bools(d.rename(updated,"str","ok")?,"ok")?.values[0] == Some(true)
  assert d.rename(updated,"str","v").is_err() && d.rename(df,"k","").is_err()
  assert d.with_column(df,d.Ints(d.series("new",[2]))).is_err()
  let single = d.frame([k])?
  assert d.with_column(single,d.Ints(d.series("k",[9]))).is_err()
  assert d.with_column(d.head(single,0)?,k).is_err()
  assert d.with_column(single,k)?.rows == 5
  let g = d.group_by(df,"k")?
  assert d.ints(d.sum(g,"v")?,"v")?.values == [Some(10),Some(2),None]
  assert d.ints(d.count(g,"v")?,"v")?.values == [Some(2),Some(1),Some(0)]
  assert d.ints(d.min(g,"v")?,"v")?.values == [Some(3),Some(2),None]
  assert d.ints(d.max(g,"v")?,"v")?.values == [Some(7),Some(2),None]
  assert d.floats(d.mean(g,"v")?,"v")?.values == [Some(5.0),Some(2.0),None]
  let floats = d.Floats(d.series("v",[1.5,3.5,5.5,6.5,7.5]))
  let gf = d.group_by(d.with_column(df,floats)?,"k")?
  assert d.floats(d.sum(gf,"v")?,"v")?.values == [Some(8.0),Some(5.5),Some(7.5)]
  assert d.floats(d.max(gf,"v")?,"v")?.values[0] == Some(6.5)
  assert d.floats(d.min(gf,"v")?,"v")?.values[0] == Some(1.5)
  let other = d.frame([d.Ints(d.nullable("k",[Some(2),None,Some(2)])),d.Strings(d.series("x",["a","b","c"]))])?
  let joined = d.left_join(df,other,"k")?
  assert joined.rows == 7 && joined.schema[2].nullable
  assert d.strings(joined,"x")?.values == [Some("a"),Some("c"),None,None,Some("a"),Some("c"),None]
  assert d.inner_join(df,other,"k")?.rows == 4
  assert d.left_join(df,d.head(other,0)?,"k")?.rows == 5
  let table = d.frame([d.Strings(d.series("k",["2"]))])?
  assert d.left_join(df,table,"k").is_err()
  let many = d.frame([d.Ints(d.series("k",(0..<1025).map(fn(i: Int) { 1 }).collect()))])?
  assert d.left_join(many,many,"k").is_err()
  let big = d.frame([d.Ints(d.series("k",[1,1])),d.Ints(d.series("v",[9223372036854775807,1]))])?
  assert d.sum(d.group_by(big,"k")?,"v").is_err()
  Ok(())
}
fn main() { assert verify().is_ok() }
"#);
}

#[test]
fn configurable_adamw_projected_attention_and_sampling() {
    run(r#"
import std.nn
import std.ai
import std.numpy as np
fn verify() -> Result[Unit,String] {
  let adam = nn.adam([2.0])
  let defaults = nn.adam_with([2.0],0.9,0.999,1.0e-8)?
  assert nn.step(adam,[0.5],0.1)?.weights == nn.step(defaults,[0.5],0.1)?.weights
  let w = nn.adamw([2.0],0.0,0.0,1.0,0.5)?
  assert (nn.step(w,[1.0],0.1)?.weights[0]-1.85).abs() < 1.0e-12
  assert nn.adamw([2.0],0.1,1.0,0.1,0.0).is_err()
  assert nn.adam_with([2.0],0.1,0.9,0.0).is_err()
  let a = np.array([1.0,0.0,0.0,1.0],[2,2])?
  let z = np.array([0.0,0.0,0.0,0.0],[2,2])?
  let v = np.array([1.0,2.0,3.0,6.0],[2,2])?
  assert np.values(ai.multi_head(z,a,v,2,true)?) == [1.0,2.0,2.0,4.0]
  assert np.values(ai.multi_head(a,a,v,1,false)?) == np.values(ai.attention(a,a,v,false)?)
  assert ai.multi_head(a,a,v,3,true).is_err()
  let model = ai.model(ai.tokenizer(["a","b"])?,a,a)?
  let t = ai.transformer(model,z,a,v,a,2)?
  assert ai.transformer_logits(t,[0,1])? == [4.0,8.0]
  assert ai.transformer_logits(t,[0,1,0]).is_err()
  assert ai.transformer(model,a,a,v,np.transpose(np.slice(a,0,0,1,1)?)?,1).is_err()
  assert ai.generate_sampled(t,"a",2,1.0,2,42)? == ai.generate_sampled(t,"a",2,1.0,2,42)?
  assert ai.sample([1.0,5.0,3.0],0.1,1,7)? == 1
  assert ai.sample([1.0,-1.0],1.0,2,0)? == ai.sample([1.0e308,-1.0e308],1.0e308,2,0)?
  assert ai.sample([1.0,5.0,3.0],1.0,2,8)? != 0
  assert ai.sample([0.0],0.0,1,0).is_err() && ai.sample([0.0],1.0,2,0).is_err()
  Ok(())
}
fn main() { assert verify().is_ok() }
"#);
}

#[test]
fn transformer_from_real_safetensors() {
    let mut header = serde_json::Map::new();
    let mut data = Vec::new();
    for name in ["embedding", "output", "query", "key", "value", "positions"] {
        let start = data.len();
        let a = if name == "query" {
            [0.0f32; 4]
        } else {
            [1.0, 0.0, 0.0, 1.0]
        };
        data.extend(a.into_iter().flat_map(f32::to_le_bytes));
        header.insert(
            name.into(),
            serde_json::json!({"dtype":"F32","shape":[2,2],"data_offsets":[start,data.len()]}),
        );
    }
    let mut json = serde_json::to_vec(&header).unwrap();
    json.resize(json.len().next_multiple_of(8), b' ');
    let mut bytes = (json.len() as u64).to_le_bytes().to_vec();
    bytes.extend(json);
    bytes.extend(data);
    run(&format!(
        r#"
import std.ai
import std.safetensors as st
fn verify() -> Result[Unit,String] {{
  let t = ai.tokenizer(["a","b"])?
  let loaded = st.load_transformer({bytes:?},t,2)?
  assert ai.transformer_logits(loaded,[0,1])? == [1.0,1.0]
  assert st.load_transformer({bytes:?},t,3).is_err()
  Ok(())
}}
fn main() {{ assert verify().is_ok() }}
"#
    ));
}

#[test]
fn csv_writing_round_trips_values_nulls_quotes_and_floats() {
    let program = load(
        r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let df = d.frame([
    d.Strings(d.nullable("名前, \"id\"", [Some("海"), Some("a,\"b\"\r\nc"), None, Some(""), Some("\u{feff}bom"), Some(" pad ")])),
    d.Ints(d.series("n", [1, -2, 0, 9223372036854775807, -9223372036854775807 - 1, 42])),
    d.Floats(d.nullable("x", [Some(1.0), Some(-0.0), None, Some(0.30000000000000004), Some(1.0e308), Some(5.0e-324)])),
    d.Bools(d.nullable("ok", [Some(true), Some(false), None, Some(true), Some(false), Some(true)])),
  ])?
  let csv = df.to_csv()?
  assert csv.starts_with("\"名前, \"\"id\"\"\",n,x,ok\r\n海,1,1.0,true\r\n\"a,\"\"b\"\"\r\nc\",-2,-0.0,false\r\n,0,,\r\n\"\",")
  assert d.to_csv(df)? == csv
  let back = d.read_csv(csv)?
  assert back == df && back.schema == df.schema
  assert d.float_values(d.head(back, 2)?, "x")?[1].to_string() == "-0"
  for opts in [
    d.CsvOptions { delimiter: ';', decimal: ',' },
    d.CsvOptions { delimiter: '\t', decimal: ',' },
    d.CsvOptions { delimiter: '、', decimal: '.' },
    d.CsvOptions { delimiter: '-', decimal: '.' },
  ] {
    assert d.read_csv_options(df.to_csv_options(opts)?, opts)? == df
  }
  assert df.to_csv_options(d.CsvOptions { delimiter: ';', decimal: ',' })?.contains("\r\n海;1;1,0;true\r\n")
  for opts in [
    d.CsvOptions { delimiter: ',', decimal: ',' },
    d.CsvOptions { delimiter: ';', decimal: ';' },
    d.CsvOptions { delimiter: ';', decimal: '_' },
    d.CsvOptions { delimiter: '"', decimal: '.' },
    d.CsvOptions { delimiter: '\n', decimal: '.' },
    d.CsvOptions { delimiter: '\u{feff}', decimal: '.' },
  ] {
    assert df.to_csv_options(opts).is_err()
  }
  // Whole F64 values keep their type; a header-only table stays readable.
  let whole = d.frame([d.Floats(d.series("v", [1.0, 2.0e20]))])?
  assert whole.to_csv()? == "v\r\n1.0\r\n200000000000000000000.0\r\n"
  assert d.read_csv(whole.to_csv()?)? == whole
  assert d.head(df, 0)?.to_csv()? == "\"名前, \"\"id\"\"\",n,x,ok\r\n"
  let single = d.frame([d.Ints(d.nullable("k", [None, Some(1), None, Some(2)]))])?
  assert single.to_csv()? == "k\r\n\r\n1\r\n\r\n2\r\n" && d.read_csv(single.to_csv()?)? == single
  // Blank lines at the end of the input are not records (ADR 0134), so a
  // one-column table cannot end with missing cells after a round trip.
  let trailing = d.frame([d.Ints(d.nullable("k", [Some(1), None]))])?
  assert trailing.to_csv()? == "k\r\n1\r\n\r\n" && d.read_csv(trailing.to_csv()?)?.row_count() == 1
  assert d.read_csv("a\n1\n\n")?.row_count() == 1
  // Inference does not see quoting: numeric-looking text is read as numbers.
  let codes = d.frame([d.Strings(d.series("code", ["007", "8"]))])?
  assert d.int_values(d.read_csv(codes.to_csv()?)?, "code")? == [7, 8]
  let wide = d.frame([d.Strings(d.series("s", (0..<64).map(fn(i: Int) { "x".repeat(70000) }).collect()))])?
  assert wide.to_csv() == Err("CSV output exceeds 4 MiB")
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
    checked.run(&mut vec![]).unwrap();
}

#[test]
fn tables_align_wide_characters_escape_cells_and_truncate_rows() {
    let out = run(r#"
import std.data as d
fn main() -> Result[Unit, String] effects { Console } {
  let df = d.frame([
    d.Strings(d.nullable("地点", [Some("海"), Some("a|b\nc"), None, Some("ｶﾅ")])),
    d.Ints(d.series("n", [1, -20, 3, 4])),
    d.Floats(d.nullable("温度", [Some(12.5), Some(-0.0), None, Some(3.0)])),
    d.Bools(d.series("ok", [true, false, true, false])),
  ])?
  println(df.to_table(2)?)
  println(d.to_table(d.select(df, ["n"])?, 4)?)
  println(d.to_table(df, 0)?)
  assert df.to_string() == df.to_table(10)?
  assert df.to_table(-1).is_err()
  let long = d.frame([d.Strings(d.series("s", ["漢".repeat(30), "y".repeat(41)]))])?
  println(long.to_string())
  Ok(())
}
"#);
    assert_eq!(
        out,
        "\
| 地点    |   n | 温度 | ok    |
| :------ | --: | ---: | :---- |
| 海      |   1 | 12.5 | true  |
| a\\|b\\nc | -20 | -0.0 | false |
| ...     | ... |  ... | ...   |
(2 of 4 rows)
|   n |
| --: |
|   1 |
| -20 |
|   3 |
|   4 |
| 地点 |   n | 温度 | ok  |
| :--- | --: | ---: | :-- |
| ...  | ... |  ... | ... |
(0 of 4 rows)
| s                                        |
| :--------------------------------------- |
| 漢漢漢漢漢漢漢漢漢漢漢漢漢漢漢漢漢漢...  |
| yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy... |
"
    );
}

#[test]
fn typed_values_reject_missing_cells_and_wrong_types() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let df = d.frame([
    d.Strings(d.series("s", ["a", "b"])),
    d.Ints(d.nullable("i", [Some(1), Some(2)])),
    d.Floats(d.nullable("f", [Some(1.5), None])),
    d.Bools(d.series("b", [true, false])),
  ])?
  assert df.string_values("s")? == ["a", "b"] && d.string_values(df, "s")? == ["a", "b"]
  assert df.int_values("i")? == [1, 2] && d.int_values(df, "i")? == [1, 2]
  assert df.bool_values("b")? == [true, false] && d.bool_values(df, "b")? == [true, false]
  assert df.float_values("f") == Err("null in column: f")
  assert d.float_values(df, "f").is_err()
  assert df.float_values("i") == Err("expected F64 column: i")
  assert df.int_values("missing") == Err("unknown column: missing")
  assert df.string_values("b").is_err() && df.bool_values("s").is_err()
  assert df.floats("f")?.to_values().is_err()
  assert d.head(df, 0)?.int_values("i")?.is_empty()
  assert d.float_values(d.head(df, 1)?, "f")? == [1.5]
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn elementwise_columns_propagate_nulls_and_check_lengths_and_overflow() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let a = d.Ints(d.nullable("a", [Some(7), None, Some(-3), Some(0)]))
  let b = d.Ints(d.series("b", [2, 5, 4, 0]))
  let x = d.Floats(d.series("x", [0.5, 1.5, 2.0, 4.0]))
  let s = d.Strings(d.series("s", ["p", "q", "r", "t"]))
  assert a.name() == "a" && a.dtype() == "Int" && a.len() == 4 && x.dtype() == "F64"
  let sum = d.add(a, b, "sum")?
  assert sum == d.Ints(d.nullable("sum", [Some(9), None, Some(1), Some(0)]))
  assert a.sub(b, "d")? == d.Ints(d.nullable("d", [Some(5), None, Some(-7), Some(0)]))
  assert a.mul(b, "m")? == d.Ints(d.nullable("m", [Some(14), None, Some(-12), Some(0)]))
  assert d.mul(b, x, "bx")? == d.Floats(d.series("bx", [1.0, 7.5, 8.0, 0.0]))
  assert d.add(x, b, "xb")?.dtype() == "F64"
  // Int division gives F64; a zero divisor fails unless the row is missing.
  assert d.div(b, a, "q").is_err()
  let a2 = d.Ints(d.nullable("a", [Some(7), None, Some(-3), None]))
  assert d.div(a2, b, "q")? == d.Floats(d.nullable("q", [Some(3.5), None, Some(-0.75), None]))
  assert d.div(x, d.Floats(d.series("z", [1.0, 1.0, -0.0, 1.0])), "q") == Err("division by zero: q")
  let max = d.Ints(d.series("m", [9223372036854775807, 1, 1, 1]))
  assert d.add(max, b, "o") == Err("integer overflow: o")
  assert d.mul(max, b, "o").is_err() && d.sub(d.Ints(d.series("m", [-9223372036854775807 - 1, 0, 0, 0])), b, "o").is_err()
  assert d.add(max, x, "o") == Err("Int value is not exact as F64: m")
  let huge = d.Floats(d.series("h", [1.0e308, 1.0, 1.0, 1.0]))
  assert d.mul(huge, x, "o").is_ok() && d.add(huge, huge, "o") == Err("non-finite result: o")
  assert d.add(a, s, "o") == Err("expected Int or F64 column: s") && d.add(s, a, "o").is_err()
  assert d.add(a, d.Ints(d.series("short", [1])), "o").is_err()
  assert d.div(x, d.Floats(d.series("short", [1.0])), "o").is_err()
  // Length is checked before the Int-to-F64 precision check.
  let big_short = d.Ints(d.series("big", [9223372036854775807]))
  assert d.add(big_short, x, "o") == Err("column length mismatch: big, x")
  assert d.div(big_short, b, "o") == Err("column length mismatch: big, b")
  assert d.mul(x, big_short, "o") == Err("column length mismatch: x, big")
  // Generic helpers for any element type.
  let labels = d.map(d.nullable("v", [Some(1), None, Some(3)]), "label", fn(v: Int) { "n" + v.to_string() })
  assert labels.name == "label" && labels.nullable && labels.values == [Some("n1"), None, Some("n3")]
  let pairs = d.zip_with(d.series("p", [1.0, 2.0, 3.0]), d.nullable("w", [Some(2), None, Some(1)]), "pw", fn(p: F64, w: Int) { p * w.to_f64() })?
  assert pairs.values == [Some(2.0), None, Some(3.0)] && pairs.nullable
  assert d.zip_with(d.series("p", [1]), d.series("w", [1, 2]), "o", fn(p: Int, w: Int) { p + w }).is_err()
  let df = d.frame([a, b, x])?
  let wider = df.with_column(d.add(df.column("a")?, df.column("x")?, "ax")?)?
  assert wider.float_values("ax").is_err() && d.floats(wider, "ax")?.values == [Some(7.5), None, Some(-1.0), Some(4.0)]
  let celsius = df.floats("x")?
  let kelvin = d.Floats(d.map(celsius, "k", fn(c: F64) { c + 273.0 }))
  assert df.with_column(kelvin)?.float_values("k")? == [273.5, 274.5, 275.0, 277.0]
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn nullable_rates_skip_conversion_only_for_incomplete_pairs() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let events = d.Ints(d.series("events", [100, 9223372036854775807, 0]))
  let seconds = d.Ints(d.nullable("seconds", [Some(4), None, None]))
  let scale = d.Floats(d.nullable("scale", [Some(0.5), None, None]))
  assert events.div(seconds, "rate")? == d.Floats(d.nullable("rate", [Some(25.0), None, None]))
  assert seconds.div(events, "q")? == d.Floats(d.nullable("q", [Some(0.04), None, None]))
  assert events.sub(scale, "x")? == d.Floats(d.nullable("x", [Some(99.5), None, None]))
  assert scale.sub(events, "x")? == d.Floats(d.nullable("x", [Some(-99.5), None, None]))
  assert scale.div(events, "x")? == d.Floats(d.nullable("x", [Some(0.005), None, None]))
  assert events.div(scale, "x")? == d.Floats(d.nullable("x", [Some(200.0), None, None]))
  let one = d.Ints(d.series("one", [1, 1, 1]))
  assert events.div(one, "x") == Err("Int value is not exact as F64: events")
  assert one.div(events, "x") == Err("Int value is not exact as F64: events")
  let limit = d.Ints(d.series("limit", [9007199254740992, -9007199254740992]))
  assert limit.div(limit, "x")? == d.Floats(d.series("x", [1.0, 1.0]))
  let zero = d.Floats(d.series("z", [-0.0, 1.0]))
  assert limit.div(zero, "x") == Err("division by zero: x")
  let huge = d.Floats(d.series("h", [1.0e308, 1.0]))
  assert huge.mul(limit, "x") == Err("non-finite result: x")
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

// ADR 0246: frames and aggregates follow their input past the former
// 1,048,576-cell cap; a join returns at most left + right rows, or 1,048,576
// cells when that allows more.
#[test]
fn data_sizes_follow_the_input() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let n = 16385
  let ones = Array.filled(n, Some(1))
  let mut columns = [d.Ints(d.nullable("k", (0..<n).map(fn(i: Int) { Some(i) }).collect()))]
  for i in 1..<64 { columns = columns.push(d.Ints(d.nullable("c" + i.to_string(), ones))) }
  let wide = d.frame(columns)?
  assert wide.rows == n && wide.col_count() == 64
  let specs = (1..<64).map(fn(i: Int) { ("c" + i.to_string(), d.Count) }).collect()
  let counts = wide.group_by("k")?.agg(specs)?
  assert counts.rows == n && counts.col_count() == 64
  assert counts.int_values("c63_count")?[n - 1] == 1
  let one = d.frame([d.Ints(d.series("c1", [1]))])?
  let joined = wide.inner_join(one, "c1")?
  assert joined.rows == n && joined.int_values("k")?[n - 1] == n - 1
  assert wide.left_join(one, "c1")?.rows == n
  let pairs = d.frame([d.Ints(d.nullable("c1", Array.filled(200, Some(1))))])?
  assert wide.head(200)?.inner_join(pairs, "c1") == Err("join exceeds 16384 rows")
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn group_row_counts_include_missing_measures_but_skip_missing_keys() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let df = d.read_csv("station,value\n海,3\n山,\n海,\n,4\n")?
  let g = df.group_by("station")?
  let totals = g.count_rows("rows")?
  assert totals.string_values("station")? == ["海", "山"]
  assert totals.int_values("rows")? == [2, 1] && !totals.schema[1].nullable
  assert g.count("value")?.int_values("value")? == [1, 0]
  assert g.count_rows("station") == Err("duplicate column: station")
  assert g.count_rows("") == Err("invalid column name")
  let ids = d.frame([d.Ints(d.series("id", [9, 2, 2]))])?
  let by_id = d.count_rows(ids.group_by("id")?, "n")?
  assert by_id.int_values("id")? == [9, 2] && by_id.int_values("n")? == [1, 2]
  assert ids.head(0)?.group_by("id")?.count_rows("n")?.rows == 0
  let missing = d.frame([d.Ints(d.nullable("id", [None, None]))])?
  assert missing.group_by("id")?.count_rows("n")?.rows == 0
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn groups_aggregate_several_measures_with_distinct_names() {
    run(r#"
import std.data as d
fn verify() -> Result[Unit, String] {
  let df = d.frame([
    d.Strings(d.nullable("store", [Some("東"), Some("西"), Some("東"), None, Some("西")])),
    d.Ints(d.nullable("qty", [Some(3), Some(5), Some(4), Some(9), None])),
    d.Floats(d.series("revenue", [30.0, 50.5, 41.0, 90.0, 7.5])),
  ])?
  let g = df.group_by("store")?
  let out = g.agg([("revenue", d.Sum), ("revenue", d.Mean), ("qty", d.Count), ("qty", d.Max), ("qty", d.Min)])?
  assert out.column_names() == ["store", "revenue_sum", "revenue_mean", "qty_count", "qty_max", "qty_min"]
  assert out.string_values("store")? == ["東", "西"]
  assert out.float_values("revenue_sum")? == [71.0, 58.0]
  assert out.float_values("revenue_mean")? == [35.5, 29.0]
  assert out.int_values("qty_count")? == [2, 1]
  assert out.int_values("qty_max")? == [4, 5] && out.int_values("qty_min")? == [3, 5]
  assert d.agg(g, [("qty", d.Mean)])?.float_values("qty_mean")? == [3.5, 5.0]
  // Single-measure helpers keep the measure's own name.
  assert d.sum(g, "qty")?.column_names() == ["store", "qty"]
  assert g.agg([("qty", d.Sum), ("qty", d.Sum)]) == Err("duplicate column: qty_sum")
  assert g.agg([]).is_err() && g.agg([("missing", d.Sum)]).is_err()
  assert g.agg([("store", d.Count)]).is_err()
  let clash = d.frame([d.Ints(d.series("v_sum", [1])), d.Ints(d.series("v", [2]))])?
  assert clash.group_by("v_sum")?.agg([("v", d.Sum)]) == Err("duplicate column: v_sum")
  let big = d.frame([d.Ints(d.series("k", [1, 1])), d.Ints(d.series("v", [9223372036854775807, 1]))])?
  assert big.group_by("k")?.agg([("v", d.Count), ("v", d.Sum)]).is_err()
  let many = d.frame([d.Ints(d.series("k", (0..<40000).collect())), d.Ints(d.series("v", (0..<40000).collect()))])?.group_by("k")?
  assert many.agg([("v", d.Sum), ("v", d.Mean)])?.rows == 40000
  assert d.Sum != d.Mean
  Ok(())
}
fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn battery_throughput_handles_irregular_samples_and_both_zero_crossings() {
    run(r#"
import std.battery as b
fn s(t: F64, i: F64, v: F64) -> b.Sample {
  b.Sample { time_s: t, current_a: i, voltage_v: v }
}
fn main() {
  let a = s(0.0, -2.0, 3.0)
  let z = s(1800.0, 0.0, 3.5)
  let end = s(3600.0, 2.0, 4.0)
  let r = b.integrate([a, end]).unwrap()
  assert r == b.integrate([a, z, end]).unwrap()
  assert r.charge_ah == 0.5 && r.discharge_ah == 0.5
  assert (r.charge_wh - 19.0 / 12.0).abs() < 1.0e-14
  assert (r.discharge_wh - 23.0 / 12.0).abs() < 1.0e-14
  assert b.integrate([s(0.0, 2.0, 4.0), s(3600.0, -2.0, 3.0)]).unwrap() == r
  let asymmetric = b.integrate([s(0.0, -1.0, 4.0), s(3600.0, 3.0, 4.0)]).unwrap()
  assert asymmetric.charge_ah == 0.125 && asymmetric.discharge_ah == 1.125
  let trace = b.integrate([s(0.0, 1.0, 3.0), s(900.0, 1.0, 3.0), s(3600.0, 1.0, 3.0)]).unwrap()
  assert trace.discharge_ah == 1.0 && trace.discharge_wh == 3.0 && trace.charge_ah == 0.0
  assert b.integrate([]).is_err() && b.integrate([a]).is_err()
  assert b.integrate([a, a]).is_err() && b.integrate([end, a]).is_err()
  assert b.integrate([a, s(1.0, F64.NAN, 3.0)]).is_err()
  assert b.integrate([s(0.0, 0.0, -1.0), end]).is_err()
  assert b.integrate([a, s(F64.INFINITY, 1.0, 3.0)]).is_err()
}
"#);
}

#[test]
fn ideal_parallel_rc_accepts_roundoff_but_rejects_negative_resistance() {
    run(r#"
import std.eis
fn arc(offset: F64) -> Array[eis.Row] {
  let mut rows: Array[eis.Row] = []
  for f in [1.0, 10.0, 100.0, 1000.0] {
    let a = f / 5.0
    let re = 0.05 / (1.0 + a * a)
    rows = rows.push(eis.Row { frequency_hz: f, real_ohm: re + offset, imag_ohm: -a * re })
  }
  rows
}
fn main() {
  let fit = eis.fit_rc(arc(0.0)).unwrap()
  assert fit.series_ohm >= 0.0 && fit.series_ohm < 1.0e-14
  assert (fit.peak_hz - 5.0).abs() < 1.0e-12 && fit.rms_ohm < 1.0e-14
  assert eis.fit_rc(arc(-0.000001)) == Err("invalid series resistance")
  let csv = "frequency_hz,real_ohm,imag_ohm\n1,2,0\n1,3,0\n"
  assert eis.analyze(csv, true) == Err("CSV record 3: expected strictly monotonic frequencies")
}
"#);
}

#[test]
fn stable_top_k_keeps_lower_token_ids_and_seeded_sampling() {
    run(r#"
import std.ai
fn main() {
  assert ai.sample([-0.0, 0.0, -1.0], 1.0, 1, 1) == Ok(0)
  for seed in 1..<20 {
    let tie = ai.sample([-0.0, 0.0, 0.0], 1.0, 2, seed).unwrap()
    assert tie == ai.sample([0.0, 0.0], 1.0, 2, seed).unwrap()
    let scores = [1.0, 4.0, 1.0, -1.0, 3.0, 4.0]
    let rank = ai.sample([4.0, 4.0, 3.0], 0.7, 3, seed).unwrap()
    assert ai.sample(scores, 0.7, 3, seed).unwrap() == [1, 5, 4][rank]
  }
  assert ai.sample([F64.NAN], 1.0, 1, 1).is_err()
  assert ai.sample([0.0], 0.0, 1, 1).is_err()
}
"#);
}

#[test]
fn columnar_series_values_behave_as_arrays_of_options() {
    // The kernels of std.data return packed nullable columns (ADR 0329);
    // every array operation still sees Array[Option[T]].
    run(r#"
import std.data as d

fn verify() -> Result[Unit, String] {
  let df = d.frame([
    d.Strings(d.nullable("k", [Some("a"), None, Some("b"), Some("a")])),
    d.Ints(d.series("v", [1, 2, 3, 4])),
    d.Floats(d.nullable("x", [Some(0.5), None, Some(-1.0), Some(2.0)])),
  ])?
  // Columns that the kernels made: a filter, group keys and an aggregate.
  let f = df.filter([true, true, false, true])?
  let sums = df.group_by("k")?.sum("v")?
  let keys = sums.strings("k")?.values
  assert keys == [Some("a"), Some("b")]
  let xs = f.floats("x")?.values
  assert xs == [Some(0.5), None, Some(2.0)]
  assert xs.len() == 3 && xs[1].is_none() && xs[2] == Some(2.0)
  let mut total = 0.0
  for x in xs { total += x.unwrap_or(10.0) }
  assert total == 12.5
  let mut n = 0
  for i in 0..<xs.len() {
    if xs[i].is_some() { n += 1 }
  }
  assert n == 2
  assert xs.iter().map(fn(x: Option[F64]) { x.is_some() }).collect() == [true, false, true]
  assert xs.reverse() == [Some(2.0), None, Some(0.5)]
  assert xs.slice(1, 3) == Some([None, Some(2.0)])
  assert xs.contains(None) && !xs.contains(Some(9.0))
  let mut ys = xs
  ys[1] = Some(4.0)
  ys = ys.push(None)
  assert ys == [Some(0.5), Some(4.0), Some(2.0), None]
  assert xs == [Some(0.5), None, Some(2.0)]
  assert ys.concat(xs).len() == 7
  let vs = f.ints("v")?.values
  assert vs.to_string() == "[Some(1), Some(2), Some(4)]"
  let first = match keys {
    [Some(k), ..] => k,
    _ => "",
  }
  assert first == "a"
  assert sums.int_values("v")? == [5, 3]
  assert d.series("s", ["p", "q"]).values == [Some("p"), Some("q")]
  assert f.strings("k")?.null_count() == 1 && f.strings("k")?.to_values().is_err()
  assert f.ints("v")?.to_values()? == [1, 2, 4]
  // A missing value written over keeps the column packed but complete.
  let mut zs = f.floats("x")?.values
  zs[1] = Some(1.0)
  assert d.nullable("z", zs).to_values()? == [0.5, 1.0, 2.0]
  assert d.nullable("z", zs).null_count() == 0
  assert d.frame([d.Floats(d.Series { name: "z", nullable: false, values: zs })])?.rows == 3
  Ok(())
}

fn main() { assert verify() == Ok(()) }
"#);
}

#[test]
fn series_checks_the_mapped_array_depth_before_building_the_record() {
    // As in the CLI, dropping a list this deep requires a large stack (ADR 0117).
    let error = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            let source = r#"
import std.data as d
enum List { End, Next(List) }
fn main() {
  let mut xs = End
  for _ in 0..<ROUNDS { xs = Next(xs) }
  let values = [xs]
  let s = d.series("deep", values)
  assert s.values.len() == 1
}
"#
            .replace(
                "ROUNDS",
                &(shiki_interpreter::VALUE_DEPTH_LIMIT - 2).to_string(),
            );
            let program = load(&source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
            check(&program).unwrap().run(&mut vec![]).unwrap_err()
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(error.code, "SHK-R005");
    assert_eq!(error.message, "value depth limit exceeded");
    let data = include_str!("../../shiki-syntax/std/data.shiki");
    assert_eq!(
        &data[error.span.start..error.span.end],
        "all_present(values)"
    );
}
