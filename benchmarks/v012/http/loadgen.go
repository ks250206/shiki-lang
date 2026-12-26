// Zero-dependency HTTP/1.1 keep-alive load generator for v0.12.0 benchmarks (#765).
package main

import (
	"bytes"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/http"
	"os"
	"sort"
	"strings"
	"sync"
	"time"
)

type result struct {
	Generator string  `json:"generator"`
	URL       string  `json:"url"`
	Conns     int     `json:"connections"`
	Duration  float64 `json:"durationSeconds"`
	Requests  int     `json:"requests"`
	Errors    int     `json:"errors"`
	ErrorRate float64 `json:"errorRate"`
	RPS       float64 `json:"rps"`
	P50Ms     float64 `json:"p50Ms"`
	P99Ms     float64 `json:"p99Ms"`
}

func runPhase(url string, conns int, duration time.Duration, expectStatus int, expectCT, expectBody, expectContains string) ([]int64, int, float64) {
	transport := &http.Transport{
		MaxIdleConns:        conns * 2,
		MaxIdleConnsPerHost: conns * 2,
		DisableCompression:  true,
	}
	client := &http.Client{
		Transport: transport,
		Timeout:   10 * time.Second,
	}
	defer transport.CloseIdleConnections()

	var wg sync.WaitGroup
	var mu sync.Mutex
	allLatencies := make([]int64, 0, 16384)
	totalErrors := 0

	startWall := time.Now()
	deadline := startWall.Add(duration)
	wantBody := []byte(expectBody)
	wantContains := []byte(expectContains)

	for i := 0; i < conns; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			mine := make([]int64, 0, 2048)
			errs := 0
			for {
				t0 := time.Now()
				if !t0.Before(deadline) {
					break
				}
				resp, err := client.Get(url)
				if err != nil {
					errs++
					continue
				}
				body, readErr := io.ReadAll(resp.Body)
				_ = resp.Body.Close()
				elapsed := time.Since(t0).Nanoseconds()
				if readErr != nil || resp.StatusCode != expectStatus {
					errs++
					continue
				}
				if expectCT != "" {
					ct := strings.ToLower(strings.TrimSpace(strings.Split(resp.Header.Get("Content-Type"), ";")[0]))
					if ct != strings.ToLower(expectCT) {
						errs++
						continue
					}
				}
				if expectBody != "" && !bytes.Equal(body, wantBody) {
					errs++
					continue
				}
				if expectContains != "" && !bytes.Contains(body, wantContains) {
					errs++
					continue
				}
				mine = append(mine, elapsed)
			}
			mu.Lock()
			allLatencies = append(allLatencies, mine...)
			totalErrors += errs
			mu.Unlock()
		}()
	}
	wg.Wait()
	elapsedSec := time.Since(startWall).Seconds()
	return allLatencies, totalErrors, elapsedSec
}

func percentileMs(sorted []int64, q int) float64 {
	if len(sorted) == 0 {
		return 0
	}
	idx := (len(sorted)*q+99)/100 - 1
	if idx < 0 {
		idx = 0
	}
	if idx >= len(sorted) {
		idx = len(sorted) - 1
	}
	return float64(sorted[idx]) / 1e6
}

func main() {
	url := flag.String("url", "", "target URL")
	conns := flag.Int("c", 32, "concurrent connections")
	warmup := flag.Duration("warmup", 1*time.Second, "warmup duration")
	duration := flag.Duration("duration", 2*time.Second, "load duration")
	expectStatus := flag.Int("expect-status", 200, "expected HTTP status")
	expectCT := flag.String("expect-ct", "", "expected Content-Type media type")
	expectBody := flag.String("expect-body", "", "exact expected body")
	expectContains := flag.String("expect-contains", "", "expected body substring")
	flag.Parse()

	if *url == "" {
		fmt.Fprintln(os.Stderr, "missing -url")
		os.Exit(2)
	}
	if *warmup > 0 {
		_, warmErrs, _ := runPhase(*url, *conns, *warmup, *expectStatus, *expectCT, *expectBody, *expectContains)
		if warmErrs > 0 {
			fmt.Fprintf(os.Stderr, "warmup failed with %d errors\n", warmErrs)
			os.Exit(1)
		}
	}
	latencies, errs, elapsed := runPhase(*url, *conns, *duration, *expectStatus, *expectCT, *expectBody, *expectContains)
	sort.Slice(latencies, func(i, j int) bool { return latencies[i] < latencies[j] })
	total := len(latencies) + errs
	errRate := 1.0
	if total > 0 {
		errRate = float64(errs) / float64(total)
	}
	rps := 0.0
	if elapsed > 0 {
		rps = float64(len(latencies)) / elapsed
	}
	out := result{
		Generator: "go-net-http",
		URL:       *url,
		Conns:     *conns,
		Duration:  elapsed,
		Requests:  len(latencies),
		Errors:    errs,
		ErrorRate: errRate,
		RPS:       rps,
		P50Ms:     percentileMs(latencies, 50),
		P99Ms:     percentileMs(latencies, 99),
	}
	enc := json.NewEncoder(os.Stdout)
	if err := enc.Encode(out); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
