// Empty-directory test helper, not part of the application or fixture host.
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"slices"
	"strings"
	"time"
)

func day(s string) time.Time {
	instant, _ := time.ParseInLocation(time.DateOnly, strings.TrimSpace(s), time.Local)
	return instant
}

func around(day time.Time) []int64 {
	if day.IsZero() {
		return nil
	}
	sec := day.Unix()
	return []int64{sec - 1, sec, sec + 1}
}

func scopedFixtures() []map[string]any {
	historical := time.Date(1968, 3, 15, 12, 0, 0, 0, time.UTC).Unix()
	future := time.Date(2045, 3, 15, 12, 0, 0, 0, time.UTC).Unix()
	earlyFold := time.Date(2023, 11, 5, 5, 30, 0, 0, time.UTC).Unix()
	lateFold := time.Date(2023, 11, 5, 6, 15, 0, 0, time.UTC).Unix()
	var fixtures []map[string]any
	for _, bounds := range [][2]string{
		{"", ""}, {"1968-03-15", "1968-03-15"}, {"2045-03-15", "2045-03-15"},
		{"2023-11-05", "2023-11-05"}, {"2018-11-04", "2018-11-04"},
		{"2011-12-30", "2011-12-30"}, {"2023-02-29", " bad "},
		{"2023-11-05", ""}, {"", "2023-11-05"}, {"0001-01-01", "0001-01-01"},
	} {
		after, before := day(bounds[0]), day(bounds[1])
		if !before.IsZero() {
			before = before.AddDate(0, 0, 1)
		}
		epochs := []int64{historical, future, earlyFold, lateFold}
		epochs = append(epochs, around(after)...)
		epochs = append(epochs, around(before)...)
		slices.Sort(epochs)
		epochs = slices.Compact(epochs)
		var rows []map[string]any
		expected := []map[string]any{}
		for i, sec := range epochs {
			account := []string{"c", "s2~c"}[i%2]
			id := fmt.Sprintf("tz-%02d", i)
			instant := time.Unix(sec, 0)
			rows = append(rows, map[string]any{"accountId": account, "id": id, "epoch": sec})
			if (after.IsZero() || !instant.Before(after)) && (before.IsZero() || instant.Before(before)) {
				expected = append(expected, map[string]any{"accountId": account, "id": id, "receivedAt": instant})
			}
		}
		slices.Reverse(expected)
		fixtures = append(fixtures, map[string]any{"after": bounds[0], "before": bounds[1], "rows": rows, "expected": expected})
	}
	return fixtures
}

func main() {
	var payload any = []time.Time{time.Unix(1700000300, 0), time.Unix(1700000200, 0)}
	if len(os.Args) == 2 && os.Args[1] == "--scoped-fixtures" {
		payload = scopedFixtures()
	}
	if err := json.NewEncoder(os.Stdout).Encode(payload); err != nil {
		panic(err)
	}
}
