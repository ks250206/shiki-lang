// Build once for the suite. The second argument is the number of calls.
package main

import (
	"fmt"
	"math/big"
	"os"
	"strconv"
	"time"
)

func tak(x, y, z int) int {
	if x <= y {
		return z
	}
	return tak(tak(x-1, y, z), tak(y-1, z, x), tak(z-1, x, y))
}

func mapWork() int {
	values := make(map[int]int)
	for i := 0; i < 1024; i++ {
		values[i] = i * 3
	}
	for i := 0; i < 4096; i++ {
		key := i * 73 % 1024
		values[key] += i % 17
	}
	checksum := 0
	for i := 0; i < 1024; i++ {
		checksum += (i + 1) * values[i]
	}
	return checksum
}

func bigint() string {
	value, factor := big.NewInt(1), big.NewInt(37)
	for i := int64(0); i < 256; i++ {
		value.Mul(value, factor).Add(value, big.NewInt(i))
	}
	return value.String()
}

func db() int {
	type row struct{ key, value int }
	facts := make([]row, 2048)
	for i := range facts {
		facts[i] = row{i % 64, i % 97}
	}
	dim := make(map[int]int)
	for i := 0; i < 64; i++ {
		dim[i] = i % 11
	}
	joined := make([]row, 0, len(facts))
	for _, f := range facts {
		if bucket, ok := dim[f.key]; ok {
			joined = append(joined, row{bucket, f.value})
		}
	}
	sums := make(map[int]int)
	for _, r := range joined {
		sums[r.key] += r.value
	}
	checksum := 0
	for k, v := range sums {
		checksum += (k + 1) * v
	}
	return checksum
}

func main() {
	calls, err := strconv.Atoi(os.Args[2])
	if err != nil {
		panic(err)
	}
	for i := 0; i < calls; i++ {
		var value any
		start := time.Now()
		switch os.Args[1] {
		case "tak":
			value = tak(18, 12, 6)
		case "map":
			value = mapWork()
		case "bigint":
			value = bigint()
		case "db":
			value = db()
		default:
			panic("unknown case")
		}
		ns := time.Since(start).Nanoseconds()
		fmt.Println(value)
		fmt.Println(ns)
	}
}
