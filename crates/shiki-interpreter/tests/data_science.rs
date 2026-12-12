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
  assert np.broadcast_shape([1,65536],[2,1]).is_err()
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
        "[Some(海), Some(山)]\n[Some(15), None]\n"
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
  let many = d.frame([d.Strings(d.series("key",(0..<257).map(fn(i: Int) { "x" }).collect()))])?
  assert d.inner_join(many,many,"key").is_err()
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
