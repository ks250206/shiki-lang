use tensor::{api, dlpack::Tensor};

fn main() -> Result<(), String> {
    let x = Tensor::from_f64(vec![2, 3], vec![1., 2., 3., 4., 5., 6.])?;
    let gram = api::gram(x)?;
    assert_eq!(gram.shape(), &[2, 2]);
    let data = gram.as_f64().unwrap();
    assert_eq!(data, &[14., 32., 32., 77.]);
    let address = data.as_ptr();

    // SAFETY: the export owns a synchronized, live CPU allocation. Keep the
    // original allocation alive for the borrow, then run its deleter once.
    let raw = gram.into_dlpack();
    let snapshot = unsafe {
        assert_eq!((*raw).dl_tensor.data.cast_const(), address.cast());
        let copy = Tensor::copy_from_dlpack(&(*raw).dl_tensor);
        ((*raw).deleter.unwrap())(raw);
        copy?
    };
    println!("{:?}", snapshot.as_f64().unwrap());
    assert_eq!(snapshot.as_f64().unwrap(), &[14., 32., 32., 77.]);

    assert!(api::gram(Tensor::from_f64(vec![6], vec![0.; 6])?).is_err());
    assert!(api::gram(Tensor::from_f32(vec![2, 3], vec![0.; 6])?).is_err());
    assert!(api::divide(10, 0).unwrap_err().contains("SHK-R004"));
    assert_eq!(api::divide(84, 2)?, 42);
    Ok(())
}
