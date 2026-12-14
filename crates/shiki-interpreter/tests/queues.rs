use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(src: &str) -> Fallible<String> {
    let program = parse(src)?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn examples_include_stale_heap_entries_and_an_unreachable_vertex() {
    assert_eq!(
        run(include_str!("../../../examples/dijkstra.shiki")).unwrap(),
        "[0, 4, 2, 5, -1]\n"
    );
    assert_eq!(
        run(include_str!("../../../examples/queues.shiki")).unwrap(),
        "(1, [2, 3])\nDeque[1, 2]\n[1, 2, 4, 4]\nSome(0)\nwater\n[(1, \"a\"), (2, \"b\")]\nSome((1, \"a\"))\nSome(3)\n[1, 2, 3]\n"
    );
}

#[test]
fn heaps_are_stable_and_persistent_in_both_directions() {
    run(r#"
struct TaskItem { cost: Int, name: String }
fn cost(t: TaskItem) -> Int { t.cost }
fn main() {
  let empty: BinaryHeap[Int] = BinaryHeap.min()
  assert empty.is_empty() && empty.len() == 0
  assert empty.peek().is_none() && empty.pop().is_none() && empty.iter().count() == 0
  let heap = empty.push(4).push(1).push(2).push(1)
  let (top, rest) = heap.pop().unwrap()
  assert top == 1 && rest.peek() == Some(1)
  assert rest.iter().collect() == [1,2,4]
  assert heap.len() == 4 && empty.len() == 0
  let take = heap.iter().take(2)
  assert take.collect() == [1,1] && take.collect() == [1,1]
  assert heap.iter().rev().collect() == [4,2,1,1]
  assert BinaryHeap.new().push(4).push(2).peek() == Some(4)
  assert BinaryHeap.max().push(4).push(7).pop().unwrap().0 == 7
  assert heap.iter().to_max_heap().iter().collect() == [4,2,1,1]
  let items = [TaskItem { cost: 6, name: "first" }, TaskItem { cost: 6, name: "second" }, TaskItem { cost: 1, name: "third" }]
  let urgent = BinaryHeap.max_by_key(cost).push(items[0]).push(items[1]).push(items[2])
  assert urgent.iter().collect() == items
  let shortest = items.iter().to_min_heap_by_key(cost)
  assert shortest.iter().collect() == [items[2], items[0], items[1]]
  let saved = shortest.pop().unwrap().1
  assert saved.push(items[2]).peek() == Some(items[2])
  assert saved.peek() == Some(items[0])
  let mut count = 0
  for x in heap { count += x }
  assert count == 8
}
"#).unwrap();
}

#[test]
fn deque_ends_indices_and_iterator_snapshots() {
    run(r#"
fn build[T](input: Iterator[T]) -> Deque[T] { input.to_deque() }
fn main() {
  let empty: Deque[Int] = Deque.new()
  assert empty.is_empty() && empty.len() == 0 && empty.iter().count() == 0
  assert empty.front().is_none() && empty.back().is_none()
  assert empty.pop_front().is_none() && empty.pop_back().is_none()
  let q = build(1..<9).push_front(0).push_back(9)
  let snapshot = q.iter()
  let (tail, a) = q.pop_back().unwrap()
  let (head, b) = a.pop_front().unwrap()
  assert head == 0 && tail == 9
  assert b.front() == Some(1) && b.back() == Some(8)
  assert b.get(-1).is_none() && b.get(8).is_none()
  for i in 0..<b.len() { assert b.get(i) == Some(i + 1) }
  assert snapshot.collect() == (0..<10).collect()
  assert snapshot.rev().collect() == (0..<10).rev().collect()
  assert empty.push_front(5).pop_back().unwrap().1.is_empty()
  assert empty.push_back(5).pop_front().unwrap().1.is_empty()
}
"#)
    .unwrap();
}

#[test]
fn sorted_ranges_extrema_and_key_order() {
    run(r#"
fn main() {
  let empty: SortedMap[Int, String] = SortedMap.new()
  let none: SortedSet[Int] = SortedSet.new()
  assert empty.min().is_none() && empty.max().is_none()
  assert empty.min_key().is_none() && empty.max_key().is_none()
  assert none.min().is_none() && none.max().is_none()
  assert none.range(0, 9).count() == 0 && empty.range_inclusive(0, 9).count() == 0
  let m = empty.insert(3, "c").insert(1, "a").insert(2, "b")
  assert m.min() == Some((1,"a")) && m.max() == Some((3,"c"))
  assert m.min_key() == Some(1) && m.max_key() == Some(3)
  assert m.contains_key(2) && !m.remove(2).contains_key(2)
  assert empty.is_empty() && m.len() == 3
  assert m.range(1, 3).collect() == [(1,"a"),(2,"b")]
  assert m.range_inclusive(2, 2).collect() == [(2,"b")]
  assert m.range(3, 0).count() == 0 && m.range(1, 1).count() == 0
  assert m.iter().to_sorted_map() == m
  assert m.values().collect() == ["a", "b", "c"]
  let raw: Map[Int, String] = [(3,"c"), (1,"x"), (2,"b"), (1,"a")].iter().to_sorted_map()
  assert raw.entries().collect() == m.entries().collect()
  let s = none.insert(3).insert(2).insert(1).insert(1)
  assert s.len() == 3 && none.is_empty()
  assert s.min() == Some(1) && s.max() == Some(3)
  assert s.range(1,3).collect() == [1,2]
  assert s.range_inclusive(2,3).collect() == [2,3]
  assert s.range(3,1).count() == 0 && s.range_inclusive(3,1).count() == 0
  assert s.range(3,3).count() == 0 && s.range_inclusive(3,3).collect() == [3]
  assert s.contains(2) && !s.remove(2).contains(2)
  assert s == [1,3,2,2].iter().to_sorted_set()
  assert s == m.keys().to_sorted_set()
}
"#)
    .unwrap();
}

#[test]
fn invalid_element_key_or_callback_is_rejected_before_running() {
    // Arrays of ordered keys are ordered keys (ADR 0115).
    for body in [
        "let q: BinaryHeap[Array[Int]] = BinaryHeap.min()",
        "let q = BinaryHeap.max_by_key(fn(i: Int) { [i] })",
    ] {
        let src = format!("fn main() effects {{ Console }} {{ {body} }}");
        assert!(check(&parse(&src).unwrap()).is_ok(), "{body}");
    }
    for body in [
        "let q: BinaryHeap[Array[Map[Int, Int]]] = BinaryHeap.min()",
        "let q = BinaryHeap.max_by_key(fn(i: Int) { [Some(Set.new().insert(i))] })",
        "let q = BinaryHeap.min_by_key(fn(i: Int) { println(i); i })",
        "let q = BinaryHeap.min().push(3).push(true)",
        "let q = Deque.new().push_front(3).push_back(false)",
        "let q = [true].iter().to_sorted_map()",
        "let q = [(1.0,2)].iter().to_sorted_map()",
        "let q = [1.0].iter().to_sorted_set()",
        "let q = SortedSet.new().insert(1).range(1, false)",
        "let q = SortedMap.new().insert(1,2).range(true, false)",
    ] {
        let src = format!("fn main() effects {{ Console }} {{ {body} }}");
        let p = parse(&src).unwrap();
        assert!(check(&p).is_err(), "{body}");
    }
}

#[test]
fn empty_conversions_and_scalar_heap_order() {
    run(r#"
fn main() {
  let xs = 3..<3
  let empty: Deque[Int] = Deque.new()
  assert xs.to_deque() == empty
  assert xs.to_min_heap().pop().is_none()
  assert xs.to_max_heap_by_key(fn(n: Int) { n }).peek().is_none()
  assert xs.to_sorted_set().is_empty()
  assert xs.enumerate().to_sorted_map().is_empty()
  assert ["😀", "a", "水"].iter().to_sorted_set().iter().collect() == ["a", "水", "😀"]
  assert [2.2, -1.1, 0.0].iter().to_min_heap().iter().collect() == [-1.1, 0.0, 2.2]
  assert [3, 1, 2].iter().to_deque() == Deque.new().push_front(1).push_front(3).push_back(2)
}
"#)
    .unwrap();
}

#[test]
fn mixed_updates_cross_tree_levels_and_retain_old_versions() {
    use std::collections::{BinaryHeap, VecDeque};
    let mut q = VecDeque::new();
    let mut heap = BinaryHeap::new();
    let mut queue_output = vec![];
    let mut heap_output = vec![];
    for i in 0..1025 {
        let x = (37 * i + 5) % 97;
        if i % 3 == 0 {
            q.push_front(x)
        } else {
            q.push_back(x)
        }
        heap.push(x);
        if i % 2 == 0 {
            queue_output.push(
                if i % 4 == 0 {
                    q.pop_front()
                } else {
                    q.pop_back()
                }
                .unwrap(),
            );
            heap_output.push(heap.pop().unwrap());
        }
    }
    let result = run(r#"
fn main() effects { Console } {
  let mut q: Deque[Int] = Deque.new()
  let mut heap: BinaryHeap[Int] = BinaryHeap.max()
  let mut qs: Array[Int] = []
  let mut hs: Array[Int] = []
  for i in 0..<1025 {
    let x = (37 * i + 5) % 97
    q = if i % 3 == 0 { q.push_front(x) } else { q.push_back(x) }
    heap = heap.push(x)
    if i % 2 == 0 {
      let (first, next) = if i % 4 == 0 { q.pop_front().unwrap() } else { q.pop_back().unwrap() }
      let (highest, rest) = heap.pop().unwrap()
      assert next.len() == q.len() - 1 && rest.len() == heap.len() - 1
      qs = qs.push(first)
      hs = hs.push(highest)
      q = next
      heap = rest
    }
  }
  println(qs)
  println(hs)
  println(q.iter().collect())
  println(heap.iter().collect())
}
"#)
    .unwrap();
    let mut sorted = heap.into_sorted_vec();
    sorted.reverse();
    assert_eq!(
        result,
        format!("{queue_output:?}\n{heap_output:?}\n{q:?}\n{sorted:?}\n")
    );
}
