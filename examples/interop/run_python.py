"""Pass NumPy tensors to Shiki using synchronized CPU DLPack capsules."""
import gc
import weakref

import numpy as np
from tensor import divide, gram, twice

matrix = np.arange(1, 7, dtype=np.float64).reshape(2, 3)
reference = weakref.ref(matrix)
answer = gram(matrix)
assert answer.dtype == np.float64 and answer.shape == (2, 2)
assert not answer.flags.owndata
assert np.array_equal(answer, matrix @ matrix.T)
print(answer)
view = answer[:, 0]
del matrix, answer
gc.collect()
assert reference() is None
assert np.array_equal(view, [14.0, 32.0])

x = np.array([1.25, 2.5, 3.75], dtype=np.float32)
for _ in range(100):
    y = twice(x)
    assert y.dtype == np.float32 and np.array_equal(y, x + x)


# NumPy 2.1+ can share read-only arrays via versioned DLPack.
if np.lib.NumpyVersion(np.__version__) >= "2.1.0":
    assert np.array_equal(twice(y), x * 4)


class Legacy:
    def __dlpack_device__(self):
        return (1, 0)

    def __dlpack__(self):
        return x.__dlpack__()


assert np.array_equal(twice(Legacy()), x * 2)


class Remote:
    def __dlpack_device__(self):
        return (2, 0)


for invalid in [np.ones((2, 3), dtype=np.int32), np.ones(6),
                np.ones((3, 2)).T, np.ones((2, 3), dtype=np.float32), Remote()]:
    try:
        gram(invalid)
    except (ValueError, RuntimeError):
        continue
    raise AssertionError("invalid device, type, shape or layout accepted")

try:
    divide(10, 0)
except RuntimeError as error:
    assert "SHK-R004" in str(error)
else:
    raise AssertionError("precondition was not checked")
assert divide(84, 2) == 42
