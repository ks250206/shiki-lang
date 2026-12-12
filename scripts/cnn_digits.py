"""Independent CNN test with the 8x8 hand-written digits bundled in scikit-learn.

Use disjoint train/validation data and validate the exported checkpoint with
the Python Safetensors reader. No network, downloads or model files required.
"""

import argparse
import json
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from safetensors.numpy import load
from sklearn.datasets import load_digits


def dataset(images, labels, indices):
    values = images[indices].astype(int).ravel().tolist()
    targets = labels[indices].astype(int).tolist()
    return (
        f"nn.dataset(nn.batch([{len(indices)},1,8,8],"
        f"{values}.iter().map(fn(x:Int){{x.to_f64()/16.0}}).collect())?,{targets})?"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("shiki", type=Path)
    args = parser.parse_args()
    images, labels = load_digits(return_X_y=True)
    groups = [np.flatnonzero(labels == i) for i in range(10)]
    training = np.concatenate([ids[:25] for ids in groups])
    validation = np.concatenate([ids[-10:] for ids in groups])
    if np.intersect1d(training, validation).size:
        raise ValueError("training and validation must use distinct samples")
    src = f"""
import std.nn
import std.safetensors as st
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let train = {dataset(images, labels, training)}
  let test = {dataset(images, labels, validation)}
  let layers = [nn.Conv2d(8,3,1,1),nn.BatchNorm2d,nn.Relu,
    nn.MaxPool2d(2,2),nn.Flatten,nn.Linear(10)]
  let model = nn.sequential([1,8,8], layers, 42)?
  let fit = nn.train(model, train, test, 16, 15, 997, 0.1)?
  let bytes = st.save_cnn(fit.model)?
  let loaded = st.load_cnn(bytes, 65536)?
  assert nn.forward(fit.model, test.inputs)? == nn.forward(loaded, test.inputs)?
  println(fit.validation_accuracy[14])
  println(Json.encode(bytes)?)
  println(Json.encode(fit.model.weights)?)
  Ok(())
}}
"""
    with TemporaryDirectory() as work:
        source = Path(work) / "digits.shiki"
        source.write_text(src, encoding="utf-8")
        result = subprocess.check_output(
            [args.shiki.resolve(), "run", source], text=True, timeout=120
        )
    accuracy, encoded, weights = result.splitlines()
    if not 0.70 <= float(accuracy) <= 1.0:
        raise ValueError(f"unexpected validation accuracy {accuracy}")
    checkpoint = load(bytes(json.loads(encoded)))
    np.testing.assert_array_equal(checkpoint["parameters"], json.loads(weights))
    print(f"Validation accuracy {float(accuracy):.0%} on 100 digits. Safetensors weights match.")


if __name__ == "__main__":
    main()
