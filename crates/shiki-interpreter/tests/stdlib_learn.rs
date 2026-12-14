//! Classical machine learning in std.learn and std.nn regression (issue #133).
use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(json!({})).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(source: &str) {
    assert_eq!(run(source).unwrap(), "");
}

// Three well separated Gaussian blobs drawn from std.random.
const BLOBS: &str = r#"
import std.learn
import std.random
import std.test

fn blobs(seed: Int, per: Int) -> (Array[Array[F64]], Array[Int]) {
  let centers = [[0.0, 0.0], [5.0, 5.0], [0.0, 6.0]]
  let mut r = random.rng(seed)
  let mut rows: Array[Array[F64]] = []
  let mut labels: Array[Int] = []
  for c in 0..<3 {
    for i in 0..<per {
      let (a, r1) = r.next_normal(centers[c][0], 0.6).unwrap()
      let (b, r2) = r1.next_normal(centers[c][1], 0.6).unwrap()
      r = r2
      rows = rows.push([a, b])
      labels = labels.push(c)
    }
  }
  (rows, labels)
}
"#;

fn with_blobs(body: &str) {
    verify(&format!("{BLOBS}\n{body}"));
}

#[test]
fn std_learn_is_portable_without_runtime_features() {
    let program = load(
        r#"
import std.learn

fn main() {
  let rows = [[0.0], [1.0], [5.0], [6.0]]
  assert learn.kmeans(rows, learn.kmeans_options(2, 1)).is_ok()
  assert learn.fit_tree_regressor(rows, [0.0, 1.0, 5.0, 6.0], learn.tree_options()).is_ok()
  assert learn.roc_auc([0, 0, 1, 1], [0.1, 0.4, 0.35, 0.8]).is_ok()
}
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
}

#[test]
fn kmeans_separates_blobs_deterministically() {
    with_blobs(
        r#"
fn main() {
  let (rows, labels) = blobs(7, 12)
  let m = learn.kmeans(rows, learn.kmeans_options(3, 1)).unwrap()
  // Clusters are numbered by their first row, so they match the blob order.
  assert m.labels == labels
  assert m.converged && m.iterations >= 1
  assert m.centroids.len() == 3 && m.centroids[1].len() == 2
  assert (m.centroids[1][0] - 5.0).abs() < 0.5 && (m.centroids[2][1] - 6.0).abs() < 0.5
  // Same seed, same model; predictions use the nearest centroid.
  let again = learn.kmeans(rows, learn.kmeans_options(3, 1)).unwrap()
  assert again.inertia == m.inertia && again.centroids == m.centroids
  assert m.predict([4.8, 5.3]) == Ok(1)
  assert m.predict_rows([[0.1, 0.2], [0.2, 5.5]]) == Ok([0, 2])
  // Inertia equals the summed squared distance to the assigned centroid.
  let mut s = 0.0
  for i in 0..<rows.len() {
    let c = m.centroids[m.labels[i]]
    s += (rows[i][0] - c[0]) * (rows[i][0] - c[0]) + (rows[i][1] - c[1]) * (rows[i][1] - c[1])
  }
  assert (s - m.inertia).abs() < 1e-9 * s
  // One restart and k = 1 also work.
  let one = learn.kmeans(rows, learn.KMeansOptions { k: 1, max_iter: 10, tolerance: 0.0, restarts: 1, seed: 9 }).unwrap()
  assert one.labels.iter().all(fn(l: Int) { l == 0 })
}
"#,
    );
}

#[test]
fn kmeans_handles_scale_duplicates_and_bad_input() {
    verify(
        r#"
import std.learn

fn main() {
  // Features near the F64 limit do not overflow the squared distances.
  let big = [[1e300], [1e300], [-1.5e300], [-1.5e300]]
  let m = learn.kmeans(big, learn.kmeans_options(2, 3)).unwrap()
  assert m.labels == [0, 0, 1, 1]
  assert m.inertia == 0.0 && m.centroids == [[1e300], [-1.5e300]]
  // An inertia beyond F64 is an error, not infinity.
  assert learn.kmeans([[1e300], [-1e300]], learn.kmeans_options(1, 3)) .map(fn(m: learn.KMeans) { m.inertia }) == Err("k-means inertia overflowed")
  // Tiny features keep their precision.
  let tiny = learn.kmeans([[1e-300], [2e-300], [9e-300], [1e-299]], learn.kmeans_options(2, 3)).unwrap()
  assert tiny.labels == [0, 0, 1, 1]
  let dup = [[1.0, 1.0], [1.0, 1.0], [1.0, 1.0]]
  assert learn.kmeans(dup, learn.kmeans_options(2, 1)) .map(fn(m: learn.KMeans) { m.labels }) == Err("k-means needs at least k distinct rows")
  assert learn.kmeans([[0.0], [1.0]], learn.kmeans_options(3, 1)).is_err()
  assert learn.kmeans([[0.0], [1.0]], learn.kmeans_options(0, 1)).is_err()
  assert learn.kmeans([[0.0, 1.0], [1.0]], learn.kmeans_options(1, 1)).is_err()
  assert learn.kmeans([[0.0], [1.0 / 0.0]], learn.kmeans_options(1, 1)).is_err()
  assert learn.kmeans([[0.0], [0.0 / 0.0]], learn.kmeans_options(1, 1)).is_err()
  assert learn.kmeans([], learn.kmeans_options(1, 1)).is_err()
  let opts = learn.KMeansOptions { k: 1, max_iter: 0, tolerance: 0.0, restarts: 1, seed: 1 }
  assert learn.kmeans([[0.0], [1.0]], opts).is_err()
  let m2 = learn.kmeans([[0.0], [1.0]], learn.kmeans_options(1, 1)).unwrap()
  assert m2.predict([0.0, 1.0]).is_err() && m2.predict([0.0 / 0.0]).is_err()
}
"#,
    );
}

#[test]
fn dbscan_finds_dense_regions_and_noise() {
    verify(
        r#"
import std.learn

fn main() {
  let rows = [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [10.0, 10.0], [10.0, 11.0], [11.0, 10.0], [50.0, 50.0], [1.0, 1.9]]
  let r = learn.dbscan(rows, 1.0, 3).unwrap()
  assert r.labels == [0, 0, 0, 1, 1, 1, -1, -1]
  assert r.clusters == 2 && r.noise == 2
  // [0, 1] and [1, 0] have only two rows within eps: border, not core.
  assert r.core == [true, false, false, true, false, false, false, false]
  // [1, 1.9] is within reach of a core point once eps grows; it becomes a border point.
  let b = learn.dbscan(rows, 1.5, 4).unwrap()
  assert b.labels[7] == 0 && !b.core[7]
  // A chain is one cluster; min_samples 1 makes every point its own core.
  let chain = learn.dbscan([[0.0], [1.0], [2.0], [3.0], [10.0]], 1.0, 2).unwrap()
  assert chain.labels == [0, 0, 0, 0, -1]
  assert learn.dbscan([[0.0], [10.0]], 1.0, 1).unwrap().labels == [0, 1]
  // The distance is inclusive and robust to huge coordinates.
  assert learn.dbscan([[1e308], [-1e308]], 1.0e308, 2).unwrap().clusters == 0
  assert learn.dbscan([[0.0], [2.0]], 2.0, 2).unwrap().labels == [0, 0]
  assert learn.dbscan(rows, 0.0, 2).is_err()
  assert learn.dbscan(rows, 0.0 / 0.0, 2).is_err()
  assert learn.dbscan(rows, 1.0, 0).is_err()
}
"#,
    );
}

#[test]
fn pca_recovers_principal_axes() {
    verify(
        r#"
import std.learn
import std.test

fn main() {
  // Points on the line y = 2x + 1: one component explains everything.
  let rows = [[0.0, 1.0], [1.0, 3.0], [2.0, 5.0], [3.0, 7.0], [-1.0, -1.0]]
  let p = learn.pca(rows, 2).unwrap()
  assert test.array_approx_eq(p.mean, [1.0, 3.0], 1e-12)
  let u = 1.0 / 5.0.sqrt()
  assert test.array_approx_eq(p.components[0], [u, 2.0 * u], 1e-12)
  assert (p.explained_variance_ratio[0] - 1.0).abs() < 1e-12
  assert p.explained_variance_ratio[1].abs() < 1e-12
  // Sample variance (divisor N - 1) along the line: 2.5 * 5.
  assert (p.explained_variance[0] - 12.5).abs() < 1e-9
  assert (p.total_variance - 12.5).abs() < 1e-9
  let z = p.transform([2.0, 5.0]).unwrap()
  assert (z[0] - 5.0.sqrt()).abs() < 1e-12
  assert test.array_approx_eq(p.inverse_transform(z).unwrap(), [2.0, 5.0], 1e-12)
  // Components are orthonormal and signed with a positive largest entry.
  let q = learn.pca([[2.0, 0.0, 1.0], [0.0, 1.0, 3.0], [1.0, 4.0, 0.0], [3.0, 2.0, 2.0], [5.0, 1.0, 1.0]], 3).unwrap()
  for a in 0..<3 {
    let c = q.components[a]
    let mut top = 0
    for f in 1..<3 { if c[f].abs() > c[top].abs() { top = f } }
    assert c[top] > 0.0
    for b in 0..<3 {
      let mut dot = 0.0
      for f in 0..<3 { dot += c[f] * q.components[b][f] }
      assert (dot - (if a == b { 1.0 } else { 0.0 })).abs() < 1e-10
    }
  }
  assert q.explained_variance[0] >= q.explained_variance[1] && q.explained_variance[1] >= q.explained_variance[2]
  let one = learn.pca([[2.0, 0.0, 1.0], [0.0, 1.0, 3.0], [1.0, 4.0, 0.0], [3.0, 2.0, 2.0], [5.0, 1.0, 1.0]], 1).unwrap()
  assert one.components == [q.components[0]]
  assert one.transform_rows([[1.0, 1.0, 1.0]]).unwrap()[0].len() == 1
  // Tiny coordinates are rescaled internally instead of underflowing.
  let tiny = learn.pca([[1e-200, 2e-200], [2e-200, 4e-200], [3e-200, 6e-200]], 1).unwrap()
  assert test.array_approx_eq(tiny.components[0], [u, 2.0 * u], 1e-12)
  assert (tiny.explained_variance_ratio[0] - 1.0).abs() < 1e-12
  // A variance beyond F64 is an error, not infinity.
  assert learn.pca([[1e300, 2e300], [-1e300, 4e300]], 1).is_err()
  assert learn.pca([[1.0, 2.0], [1.0, 2.0]], 1) .map(fn(p: learn.Pca) { p.mean }) == Err("PCA needs rows with non-zero variance")
  assert learn.pca([[1.0, 2.0]], 1).is_err()
  assert learn.pca(rows, 3).is_err() && learn.pca(rows, 0).is_err()
  assert p.transform([1.0]).is_err() && p.inverse_transform([1.0]).is_err()
}
"#,
    );
}

#[test]
fn decision_trees_fit_classification_and_regression() {
    verify(
        r#"
import std.learn

fn main() {
  // Two levels of Gini splits.
  let rows = [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]
  let t = learn.fit_tree_classifier(rows, [0, 0, 1, 2], 3, learn.tree_options()).unwrap()
  for i in 0..<4 { assert t.classify(rows[i]) == Ok([0, 0, 1, 2][i]) }
  assert t.depth() == 2 && t.leaf_count() == 3 && t.node_count() == 5
  assert t.probabilities([0.9, 0.9]) == Ok([0.0, 0.0, 1.0])
  assert t.predict([0.0, 0.0]).is_err()
  // Thresholds are midpoints: 0.5 separates 0 and 1.
  assert t.classify([0.49, 1.0]) == Ok(0) && t.classify([0.51, 0.0]) == Ok(1)
  // Greedy CART cannot split XOR: no single split lowers the Gini impurity.
  let xor = learn.fit_tree_classifier(rows, [0, 1, 1, 0], 2, learn.tree_options()).unwrap()
  assert xor.node_count() == 1 && xor.probabilities([0.0, 0.0]) == Ok([0.5, 0.5])
  // Regression: a step function is fitted exactly; leaves hold means.
  let xs = [[1.0], [2.0], [3.0], [4.0], [5.0], [6.0]]
  let ys = [1.0, 1.0, 1.0, 7.0, 7.0, 9.0]
  let r = learn.fit_tree_regressor(xs, ys, learn.tree_options()).unwrap()
  for i in 0..<6 { assert r.predict(xs[i]) == Ok(ys[i]) }
  assert r.feature_importances() == [1.0]
  let stump = learn.fit_tree_regressor(xs, ys, learn.TreeOptions { max_depth: 1, min_samples_split: 2, min_samples_leaf: 1, max_features: 0, seed: 0 }).unwrap()
  assert stump.predict([1.0]) == Ok(1.0) && stump.predict([6.0]) == Ok(23.0 / 3.0)
  // min_samples_leaf keeps at least 3 rows per leaf.
  let wide = learn.fit_tree_regressor(xs, ys, learn.TreeOptions { max_depth: 8, min_samples_split: 2, min_samples_leaf: 3, max_features: 0, seed: 0 }).unwrap()
  assert wide.leaf_count() == 2
  // Constant targets give a single leaf; importances stay zero.
  let flat = learn.fit_tree_regressor(xs, [2.0, 2.0, 2.0, 2.0, 2.0, 2.0], learn.tree_options()).unwrap()
  assert flat.node_count() == 1 && flat.feature_importances() == [0.0]
  // Ties on the feature value cannot be split.
  let same = learn.fit_tree_classifier([[1.0], [1.0]], [0, 1], 2, learn.tree_options()).unwrap()
  assert same.probabilities([1.0]) == Ok([0.5, 0.5]) && same.classify([1.0]) == Ok(0)
  // Large targets do not overflow the squared error.
  let big = learn.fit_tree_regressor([[0.0], [1.0], [2.0]], [1e308, -1e308, 1e308], learn.tree_options()).unwrap()
  assert big.predict([1.0]) == Ok(-1e308) && big.predict([2.0]) == Ok(1e308)
  // Errors.
  assert learn.fit_tree_classifier(rows, [0, 1, 2, 0], 2, learn.tree_options()).is_err()
  assert learn.fit_tree_classifier(rows, [0, 1, 1, 0], 1, learn.tree_options()).is_err()
  assert learn.fit_tree_classifier(rows, [0, 1, 1], 2, learn.tree_options()).is_err()
  assert learn.fit_tree_regressor(xs, [1.0, 1.0, 1.0, 1.0, 1.0, 0.0 / 0.0], learn.tree_options()).is_err()
  assert learn.fit_tree_regressor(xs, ys, learn.TreeOptions { max_depth: 0, min_samples_split: 2, min_samples_leaf: 1, max_features: 0, seed: 0 }).is_err()
  assert learn.fit_tree_regressor(xs, ys, learn.TreeOptions { max_depth: 3, min_samples_split: 2, min_samples_leaf: 1, max_features: 2, seed: 0 }).is_err()
  assert r.predict([1.0, 2.0]).is_err() && r.predict([1.0 / 0.0]).is_err()
}
"#,
    );
}

#[test]
fn random_forests_are_seeded_and_accurate() {
    with_blobs(
        r#"
fn main() {
  let (rows, labels) = blobs(11, 10)
  let opts = learn.ForestOptions { trees: 12, max_depth: 6, min_samples_leaf: 1, max_features: 0, bootstrap: true, seed: 5 }
  let f = learn.fit_forest_classifier(rows, labels, 3, opts).unwrap()
  assert f.tree_count() == 12 && f.estimators().len() == 12
  let mut hit = 0
  for i in 0..<rows.len() { if f.classify(rows[i]) == Ok(labels[i]) { hit += 1 } }
  assert hit >= 29
  let p = f.probabilities([5.0, 5.0]).unwrap()
  assert p.len() == 3 && (p[0] + p[1] + p[2] - 1.0).abs() < 1e-12 && p[1] > 0.5
  let imp = f.feature_importances()
  assert (imp[0] + imp[1] - 1.0).abs() < 1e-12
  // Same seed: same forest. Another seed: other bootstrap samples.
  let g = learn.fit_forest_classifier(rows, labels, 3, opts).unwrap()
  assert g.probabilities([2.5, 3.0]) == f.probabilities([2.5, 3.0])
  let other = learn.ForestOptions { trees: 12, max_depth: 6, min_samples_leaf: 1, max_features: 0, bootstrap: true, seed: 6 }
  let h = learn.fit_forest_classifier(rows, labels, 3, other).unwrap()
  assert h.feature_importances() != imp
  // Regression without bootstrap and with every feature equals one tree.
  let ys: Array[F64] = rows.iter().map(fn(r: Array[F64]) { r[0] - 2.0 * r[1] }).collect()
  let all = learn.ForestOptions { trees: 3, max_depth: 4, min_samples_leaf: 1, max_features: 2, bootstrap: false, seed: 1 }
  let fr = learn.fit_forest_regressor(rows, ys, all).unwrap()
  let tr = learn.fit_tree_regressor(rows, ys, learn.TreeOptions { max_depth: 4, min_samples_split: 2, min_samples_leaf: 1, max_features: 0, seed: 0 }).unwrap()
  assert fr.predict([1.0, 2.0]) == tr.predict([1.0, 2.0])
  assert fr.classify([1.0, 2.0]).is_err() && f.predict([1.0, 2.0]).is_err()
  assert learn.fit_forest_regressor(rows, ys, learn.ForestOptions { trees: 0, max_depth: 4, min_samples_leaf: 1, max_features: 0, bootstrap: true, seed: 1 }).is_err()
  assert learn.fit_forest_regressor(rows, ys, learn.ForestOptions { trees: 1, max_depth: 4, min_samples_leaf: 1, max_features: 3, bootstrap: true, seed: 1 }).is_err()
}
"#,
    );
}

#[test]
fn gradient_boosting_reduces_loss() {
    with_blobs(
        r#"
fn main() {
  let xs = [[0.0], [1.0], [2.0], [3.0], [4.0], [5.0], [6.0], [7.0]]
  let ys = [0.0, 1.0, 4.0, 9.0, 16.0, 25.0, 36.0, 49.0]
  let opts = learn.BoostingOptions { rounds: 30, learning_rate: 0.3, max_depth: 2, min_samples_leaf: 1, subsample: 1.0, max_features: 0, seed: 1 }
  let m = learn.fit_boosting_regressor(xs, ys, opts).unwrap()
  assert m.tree_count() == 30 && m.train_loss.len() == 30
  for i in 1..<30 { assert m.train_loss[i] <= m.train_loss[i - 1] }
  assert m.train_loss[29] < 0.5
  assert (m.predict([5.0]).unwrap() - 25.0).abs() < 1.5
  assert m.classify([5.0]).is_err() && m.decision_function([5.0]).is_err()
  // Subsampling is seeded.
  let sub = learn.BoostingOptions { rounds: 10, learning_rate: 0.3, max_depth: 2, min_samples_leaf: 1, subsample: 0.5, max_features: 0, seed: 4 }
  let a = learn.fit_boosting_regressor(xs, ys, sub).unwrap()
  let b = learn.fit_boosting_regressor(xs, ys, sub).unwrap()
  assert a.train_loss == b.train_loss && a.predict([2.5]) == b.predict([2.5])

  // Binary logistic loss.
  let (rows, labels) = blobs(3, 6)
  let bin: Array[Int] = labels.iter().map(fn(c: Int) { if c == 1 { 1 } else { 0 } }).collect()
  let c2 = learn.BoostingOptions { rounds: 8, learning_rate: 0.5, max_depth: 2, min_samples_leaf: 1, subsample: 1.0, max_features: 0, seed: 2 }
  let g = learn.fit_boosting_classifier(rows, bin, 2, c2).unwrap()
  assert g.tree_count() == 8 && g.train_loss[7] < g.train_loss[0]
  let p = g.probabilities([5.0, 5.0]).unwrap()
  assert p.len() == 2 && p[1] > 0.9 && (p[0] + p[1] - 1.0).abs() < 1e-15
  assert g.decision_function([5.0, 5.0]).unwrap().len() == 1
  // Softmax loss: one tree per class and round.
  let g3 = learn.fit_boosting_classifier(rows, labels, 3, c2).unwrap()
  assert g3.tree_count() == 24
  for i in 0..<rows.len() { assert g3.classify(rows[i]) == Ok(labels[i]) }
  assert g3.train_loss[7] < 0.1
  // Every class must be present; options are validated.
  assert learn.fit_boosting_classifier(rows, bin, 3, c2).is_err()
  assert learn.fit_boosting_regressor(xs, ys, learn.BoostingOptions { rounds: 1, learning_rate: 0.0, max_depth: 2, min_samples_leaf: 1, subsample: 1.0, max_features: 0, seed: 1 }).is_err()
  assert learn.fit_boosting_regressor(xs, ys, learn.BoostingOptions { rounds: 1, learning_rate: 0.1, max_depth: 2, min_samples_leaf: 1, subsample: 1.5, max_features: 0, seed: 1 }).is_err()
  assert learn.fit_boosting_regressor(xs, ys, learn.BoostingOptions { rounds: 0, learning_rate: 0.1, max_depth: 2, min_samples_leaf: 1, subsample: 1.0, max_features: 0, seed: 1 }).is_err()
  assert learn.boosting_options(1).rounds == 100
}
"#,
    );
}

#[test]
fn k_nearest_neighbours_use_the_vector_index() {
    verify(
        r#"
import std.learn

fn main() {
  let rows = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [5.0, 5.0], [6.0, 5.0], [5.0, 6.0]]
  let labels = [0, 0, 0, 1, 1, 1]
  let k = learn.knn_classifier(rows, labels, 2, 3, learn.Uniform).unwrap()
  assert k.classify([0.5, 0.5]) == Ok(0) && k.classify([5.2, 5.1]) == Ok(1)
  let near = k.neighbors([0.0, 0.0]).unwrap()
  assert near.len() == 3 && near[0].row == 0 && near[0].distance == 0.0
  // Equal distances are ordered by training row.
  assert near[1].row == 1 && near[2].row == 2 && near[1].distance == 1.0
  assert k.probabilities([0.5, 0.5]) == Ok([1.0, 0.0])
  // A 2-2 tie goes to the lower class.
  let even = learn.knn_classifier([[0.0], [1.0], [3.0], [4.0]], [1, 1, 0, 0], 2, 4, learn.Uniform).unwrap()
  assert even.classify([2.0]) == Ok(0)
  // Inverse-distance weighting favours the closer pair; exact matches win outright.
  let w = learn.knn_classifier([[0.0], [1.0], [3.0], [4.0]], [1, 1, 0, 0], 2, 4, learn.InverseDistance).unwrap()
  assert w.classify([1.5]) == Ok(1)
  assert w.probabilities([3.0]) == Ok([1.0, 0.0])
  // Regression averages the neighbours' targets; k larger than N uses all rows.
  let r = learn.knn_regressor([[0.0], [1.0], [2.0], [10.0]], [0.0, 10.0, 20.0, 1e308], 2, learn.Uniform).unwrap()
  assert r.predict([0.4]) == Ok(5.0)
  let all = learn.knn_regressor([[0.0], [2.0]], [1e308, 1e308], 9, learn.Uniform).unwrap()
  assert all.predict([1.0]) == Ok(1e308)
  let rd = learn.knn_regressor([[0.0], [1.0], [4.0]], [0.0, 3.0, 9.0], 2, learn.InverseDistance).unwrap()
  assert rd.predict([0.25]) == Ok(0.75)
  assert rd.predict([1.0]) == Ok(3.0)
  assert r.classify([0.0]).is_err() && k.predict([0.0, 0.0]).is_err()
  assert k.classify([0.0]).is_err() && k.classify([0.0 / 0.0, 0.0]).is_err()
  assert learn.knn_classifier(rows, labels, 2, 0, learn.Uniform).is_err()
  assert learn.knn_classifier(rows, [0, 0, 0, 1, 1, 2], 2, 1, learn.Uniform).is_err()
}
"#,
    );
}

#[test]
fn classification_metrics_handle_degenerate_inputs() {
    verify(
        r#"
import std.learn

fn main() {
  let truth = [0, 0, 1, 1, 2, 2, 2]
  let pred = [0, 1, 1, 1, 2, 0, 2]
  let cm = learn.confusion_matrix(truth, pred, 3).unwrap()
  assert cm.counts == [[1, 1, 0], [0, 2, 0], [1, 0, 2]]
  assert cm.total() == 7 && cm.accuracy() == 5.0 / 7.0
  let r = cm.report()
  assert r.precision == [0.5, 2.0 / 3.0, 1.0]
  assert r.recall == [0.5, 1.0, 2.0 / 3.0]
  assert r.support == [2, 2, 3]
  assert r.f1[1] == 0.8 && r.f1[2] == 0.8
  assert (r.macro_f1 - (0.5 + 0.8 + 0.8) / 3.0).abs() < 1e-15
  assert (r.weighted_f1 - (2.0 * 0.5 + 2.0 * 0.8 + 3.0 * 0.8) / 7.0).abs() < 1e-15
  assert learn.classification_report(truth, pred, 3).unwrap().accuracy == 5.0 / 7.0
  assert learn.accuracy(truth, pred) == Ok(5.0 / 7.0)
  assert learn.precision(truth, pred, 1) == Ok(2.0 / 3.0)
  assert learn.recall(truth, pred, 2) == Ok(2.0 / 3.0)
  assert learn.f1(truth, pred, 0) == Ok(0.5)
  // Zero denominators give 0 instead of NaN.
  assert learn.precision([0, 0], [0, 0], 1) == Ok(0.0)
  assert learn.recall([0, 0], [1, 1], 1) == Ok(0.0)
  assert learn.f1([0, 0], [0, 0], 1) == Ok(0.0)
  let empty = learn.confusion_matrix([0, 0], [0, 0], 2).unwrap().report()
  assert empty.precision == [1.0, 0.0] && empty.macro_f1 == 0.5
  assert learn.confusion_matrix([0, 3], [0, 1], 3).is_err()
  assert learn.confusion_matrix([0, 1], [0, -1], 3).is_err()
  assert learn.confusion_matrix([0, 1], [0], 3).is_err()
  assert learn.confusion_matrix([], [], 3).is_err()
  assert learn.accuracy([], []).is_err()

  // ROC AUC: the scikit-learn documentation example.
  assert learn.roc_auc([0, 0, 1, 1], [0.1, 0.4, 0.35, 0.8]) == Ok(0.75)
  assert learn.roc_auc([0, 1], [0.0, 1.0]) == Ok(1.0)
  assert learn.roc_auc([1, 0], [0.0, 1.0]) == Ok(0.0)
  // Constant scores and ties count one half.
  assert learn.roc_auc([0, 1, 0, 1], [0.5, 0.5, 0.5, 0.5]) == Ok(0.5)
  assert learn.roc_auc([0, 1, 1], [0.2, 0.2, 0.9]) == Ok(0.75)
  let curve = learn.roc_curve([0, 0, 1, 1], [0.1, 0.4, 0.35, 0.8]).unwrap()
  assert curve.len() == 4
  assert curve[0].threshold == 0.8 && curve[0].fpr == 0.0 && curve[0].tpr == 0.5
  assert curve[1].threshold == 0.4 && curve[1].fpr == 0.5 && curve[1].tpr == 0.5
  assert curve[3].fpr == 1.0 && curve[3].tpr == 1.0
  // Degenerate inputs are errors, never NaN.
  assert learn.roc_auc([1, 1], [0.1, 0.2]) == Err("ROC is undefined without both positive and negative labels")
  assert learn.roc_auc([0, 0], [0.1, 0.2]).is_err()
  assert learn.roc_auc([0, 1], [0.1, 0.0 / 0.0]) == Err("non-finite score")
  assert learn.roc_auc([0, 1], [0.1, 1.0 / 0.0]).is_err()
  assert learn.roc_auc([0, 2], [0.1, 0.2]) == Err("expected binary labels 0 or 1")
  assert learn.roc_auc([0, 1], [0.1]).is_err()
  assert learn.roc_curve([], []).is_err()
  // Macro one-vs-rest AUC from class probabilities.
  let probs = [[0.8, 0.1, 0.1], [0.2, 0.7, 0.1], [0.1, 0.2, 0.7], [0.6, 0.3, 0.1]]
  assert learn.roc_auc_ovr([0, 1, 2, 0], probs, 3) == Ok(1.0)
  assert learn.roc_auc_ovr([0, 1, 1, 0], probs, 3).is_err()
  assert learn.roc_auc_ovr([0, 1, 2, 0], [[1.0]], 3).is_err()
}
"#,
    );
}

#[test]
fn nn_regression_trains_with_mean_squared_error() {
    verify(
        r#"
import std.nn as nn

fn data(n: Int) -> nn.RegressionDataset {
  let mut xs: Array[F64] = []
  let mut ys: Array[F64] = []
  for i in 0..<n {
    let x = -1.0 + 2.0 * i.to_f64() / (n - 1).to_f64()
    xs = xs.push(x)
    ys = ys.push(x * x)
  }
  nn.regression_dataset(nn.batch([n, 1], xs).unwrap(), ys).unwrap()
}

fn main() {
  let all = data(24)
  assert all.outputs == 1
  let train = all.select([0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22]).unwrap()
  let valid = all.select([1, 5, 9, 13, 17, 21]).unwrap()
  assert train.inputs.shape == [12, 1] && train.targets[1] == all.targets[2]
  let model = nn.sequential([1], [nn.Linear(12), nn.Relu, nn.Linear(1)], 7).unwrap()
  let r = nn.train_regression(model, train, valid, 4, 60, 11, 0.05).unwrap()
  assert r.loss.len() == 60 && r.validation_mse.len() == 60
  assert r.loss[59] < r.loss[0] / 4.0
  // The reported validation MSE is nn.mse of the predictions.
  let pred = nn.predict(r.model, valid.inputs).unwrap()
  assert pred.len() == 6
  assert nn.mse(pred, valid.targets) == Ok(r.validation_mse[59])
  let g = nn.backward_mse(r.model, valid.inputs, valid.targets).unwrap()
  assert g.loss == r.validation_mse[59]
  assert g.weights.len() == r.model.weights.len() && g.input.shape == [6, 1]
  // The same options give the same weights; the method form agrees.
  let again = model.train_regression_with(train, valid, nn.TrainOptions { batch_size: 4, epochs: 60, seed: 11, rate: 0.05 }).unwrap()
  assert again.model.weights == r.model.weights

  // Gradient of a single linear unit: d/dw mean((w x + b - t)^2).
  let lin = nn.from_weights([1], [nn.Linear(1)], [2.0, 1.0], 65536).unwrap()
  let x = nn.batch([2, 1], [1.0, 3.0]).unwrap()
  let gl = lin.backward_mse(x, [0.0, 4.0]).unwrap()
  // Outputs 3 and 7, errors 3 and 3: loss 9, dW = (2*3*1 + 2*3*3) / 2, db = (6 + 6) / 2.
  assert gl.loss == 9.0 && gl.weights == [12.0, 6.0] && gl.input.values == [6.0, 6.0]

  // Multi-output targets are [N, outputs].
  let two = nn.sequential([1], [nn.Linear(2)], 3).unwrap()
  let d2 = nn.regression_dataset(nn.batch([2, 1], [0.0, 1.0]).unwrap(), [1.0, 2.0, 3.0, 4.0]).unwrap()
  assert d2.outputs == 2
  assert nn.train_regression(two, d2, d2, 2, 3, 1, 0.1).is_ok()
  // Errors: target width, non-finite targets, image outputs, bad options.
  assert nn.train_regression(model, d2, d2, 2, 3, 1, 0.1).is_err()
  assert nn.regression_dataset(x, [1.0, 2.0, 3.0]).is_err()
  assert nn.regression_dataset(x, [1.0, 0.0 / 0.0]).is_err()
  assert nn.train_regression(model, train, valid, 0, 1, 1, 0.1).is_err()
  assert nn.train_regression(model, train, valid, 4, 1, 0, 0.1).is_err()
  assert nn.train_regression(model, train, valid, 4, 1, 1, 0.0).is_err()
  let conv = nn.sequential([1, 3, 3], [nn.Conv2d(1, 1, 1, 0)], 3).unwrap()
  let img = nn.batch([1, 1, 3, 3], [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]).unwrap()
  assert nn.backward_mse(conv, img, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) == Err("expected a feature-vector output for regression")
  assert lin.backward_mse(x, [0.0]).is_err()
}
"#,
    );
}

#[test]
fn nn_classification_training_is_unchanged() {
    // The classification API and results stay as they were before regression.
    verify(
        r#"
import std.nn as nn

fn main() {
  let x = nn.batch([4, 2], [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0]).unwrap()
  let d = nn.dataset(x, [0, 1, 1, 0]).unwrap()
  let model = nn.sequential([2], [nn.Linear(8), nn.Relu, nn.Linear(2)], 5).unwrap()
  let a = nn.train(model, d, d, 2, 5, 9, 0.1).unwrap()
  let b = model.train_with(d, d, nn.TrainOptions { batch_size: 2, epochs: 5, seed: 9, rate: 0.1 }).unwrap()
  assert a.model.weights == b.model.weights && a.loss.len() == 5
  assert nn.backward(model, x, [0, 1, 1, 0]).is_ok()
  let reg = nn.regression_dataset(x, [0.0, 1.0, 1.0, 0.0]).unwrap()
  // A regression dataset needs train_regression; classification still rejects Softmax heads.
  let soft = nn.sequential([2], [nn.Linear(2), nn.Softmax], 5).unwrap()
  assert nn.train(soft, d, d, 2, 1, 9, 0.1).is_err()
  assert nn.train_regression(nn.sequential([2], [nn.Linear(1)], 5).unwrap(), reg, reg, 2, 1, 9, 0.1).is_ok()
}
"#,
    );
}

#[test]
fn review_fixes_subnormal_scale_huge_query_and_infinite_distance() {
    verify(
        r#"
import std.learn as learn

fn main() {
  // Subnormal training data must not overflow 1.0 / scale into NaN.
  let sub = [[0.0, 0.0], [1.0e-315, 0.0], [1.0e-315, 1.0e-315], [0.0, 1.0e-315]]
  let km_sub = learn.kmeans(sub, learn.kmeans_options(2, 7)).unwrap()
  assert km_sub.inertia.is_finite()
  assert km_sub.predict([0.0, 0.0]).is_ok()
  let p_sub = learn.pca(sub, 1).unwrap()
  let z = p_sub.transform([1.0e-315, 0.0]).unwrap()
  assert z[0].is_finite()
  let rec = p_sub.inverse_transform(z).unwrap()
  assert rec[0].is_finite() && rec[1].is_finite()

  // Huge test query against small training centroids must not overflow dist2.
  let small = [[0.0, 0.0], [0.1, 0.0], [10.0, 0.0], [10.1, 0.0]]
  let km = learn.kmeans(small, learn.kmeans_options(2, 1)).unwrap()
  let c0 = km.predict([0.0, 0.0]).unwrap()
  let c1 = km.predict([10.0, 0.0]).unwrap()
  assert c0 != c1
  assert km.predict([1.0e10, 0.0]).unwrap() == c1
  assert km.predict([-1.0e10, 0.0]).unwrap() == c0
  assert km_sub.predict([1.0e200, 0.0]).is_ok()

  // Huge L2 distance in k-NN fails closed cleanly (Err) rather than producing NaN.
  let far = learn.knn_classifier([[-1.0e308]], [1], 2, 1, learn.InverseDistance).unwrap()
  assert far.probabilities([1.0e308]).is_err()
  let large = learn.knn_classifier([[0.0], [1.0e300]], [0, 1], 2, 2, learn.InverseDistance).unwrap()
  let probs = large.probabilities([0.5e300]).unwrap()
  assert probs[0].is_finite() && probs[1].is_finite()
}
"#,
    );
}

#[test]
fn average_precision_groups_ties_and_handles_rare_positives() {
    verify(
        r#"
import std.learn
fn main() {
  let y = [0, 0, 1, 1]
  let scores = [0.1, 0.4, 0.35, 0.8]
  let ap = learn.average_precision(y, scores).unwrap()
  assert (ap - 5.0 / 6.0).abs() < 1.0e-15
  assert learn.roc_auc(y, scores) == Ok(0.75)
  assert learn.average_precision([1,0,0,0], [-0.0,0.0,0.0,0.0]) == Ok(0.25)
  assert learn.average_precision([0,0,0,1], [0.0,0.0,0.0,-0.0]) == Ok(0.25)
  assert learn.average_precision([1,1], [0.1,0.2]) == Ok(1.0)
  assert learn.roc_auc([1,1], [0.1,0.2]).is_err()
  assert learn.average_precision([0], [0.1]).is_err()
  assert learn.average_precision([1], []).is_err()
  assert learn.average_precision([2], [0.5]).is_err()
  assert learn.average_precision([1], [F64.INFINITY]).is_err()
}
"#,
    );
}

#[test]
fn regression_scales_overflowing_sums_and_preserves_minibatch_order() {
    verify(
        r#"
import std.nn
fn main() {
  let x = nn.batch([2,1], [0.0,0.0]).unwrap()
  let y = [1.0e154, -1.0e154]
  let model = nn.from_weights([1], [nn.Linear(1)], [0.0,0.0], 100).unwrap()
  let data = nn.regression_dataset(x, y).unwrap()
  let expected = nn.mse([0.0,0.0], y).unwrap()
  assert (expected / 1.0e308 - 1.0).abs() < 1.0e-14
  let grad = nn.backward_mse(model, x, y).unwrap()
  assert grad.loss == expected && grad.weights == [0.0,0.0]
  let run = nn.train_regression(model, data, data, 2, 1, 42, 0.01).unwrap()
  assert run.loss == [expected] && run.validation_mse == [expected]
  assert nn.mse([1.5e154,0.0], [0.0,0.0]).unwrap().is_finite()
  assert nn.mse([1.5e154], [0.0]).is_err()
  assert nn.mse([F64.NAN], [0.0]).is_err()
  let batch = nn.batch([2,2], [1.0,2.0,3.0,4.0]).unwrap()
  let pairs = nn.regression_dataset(batch, [5.0,6.0,7.0,8.0]).unwrap()
  let selected = nn.select_regression(pairs, [1,0,1]).unwrap()
  assert selected.inputs.values == [3.0,4.0,1.0,2.0,3.0,4.0]
  assert selected.targets == [7.0,8.0,5.0,6.0,7.0,8.0]
  assert nn.select_regression(pairs, [-1]).is_err()
  let labels = nn.dataset(batch, [0,1]).unwrap()
  let cls = nn.select(labels, [1,0,1]).unwrap()
  assert cls.inputs == selected.inputs && cls.labels == [1,0,1]
}
"#,
    );
}
