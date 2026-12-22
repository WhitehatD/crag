// Writes go_sumdb.json: trees, proofs and tiles from golang.org/x/mod/sumdb/tlog,
// the implementation the C2SP tile format comes from.
//
//	go mod init gen && go get golang.org/x/mod@v0.44.0 && go run gen.go > go_sumdb.json
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"strings"

	"golang.org/x/mod/sumdb/tlog"
)

type hashes []tlog.Hash

func (h hashes) ReadHashes(indexes []int64) ([]tlog.Hash, error) {
	out := make([]tlog.Hash, len(indexes))
	for i, x := range indexes {
		out[i] = h[x]
	}
	return out, nil
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func hexes(proof []tlog.Hash) []string {
	out := []string{}
	for _, h := range proof {
		out = append(out, hex.EncodeToString(h[:]))
	}
	return out
}

func main() {
	const size = 70000
	var stored hashes
	for i := range int64(size) {
		h, err := tlog.StoredHashes(i, fmt.Appendf(nil, "leaf %d", i), stored)
		check(err)
		stored = append(stored, h...)
	}

	sizes := []int64{1, 2, 3, 100, 255, 256, 257, 511, 512, 513, 65535, 65536, 65537, size}
	roots := []map[string]any{}
	inclusion := []map[string]any{}
	consistency := []map[string]any{}
	for _, n := range sizes {
		root, err := tlog.TreeHash(n, stored)
		check(err)
		roots = append(roots, map[string]any{"size": n, "root": hex.EncodeToString(root[:])})
		for _, i := range []int64{0, n / 3, n - 1} {
			proof, err := tlog.ProveRecord(n, i, stored)
			check(err)
			inclusion = append(inclusion, map[string]any{"size": n, "index": i, "proof": hexes(proof)})
		}
		for _, m := range sizes {
			if m <= n {
				proof, err := tlog.ProveTree(n, m, stored)
				check(err)
				consistency = append(consistency, map[string]any{"old": m, "new": n, "proof": hexes(proof)})
			}
		}
	}

	// Every hash tile of the whole tree, the partial ones too: "<path>
	// <SHA-256 of its bytes>", without Go's tile height in the path.
	all := sha256.New()
	tiles := map[string]string{}
	list := tlog.NewTiles(8, 0, size)
	for _, tile := range list {
		data, err := tlog.ReadTileData(tile, stored)
		check(err)
		path := strings.Replace(tile.Path(), "tile/8/", "tile/", 1)
		sum := hex.EncodeToString(sha256Sum(data))
		fmt.Fprintf(all, "%s %s\n", path, sum)
		if tile.W < 256 || tile.L > 0 {
			tiles[path] = sum
		}
	}

	fmt.Println("{")
	printList("roots", roots)
	printList("inclusion", inclusion)
	printList("consistency", consistency)
	fmt.Printf(" \"tiles\": %s\n}\n", line(map[string]any{
		"count": len(list), "all": hex.EncodeToString(all.Sum(nil)), "some": tiles,
	}))
}

// One case a line.
func printList(name string, cases []map[string]any) {
	lines := []string{}
	for _, c := range cases {
		lines = append(lines, "  "+line(c))
	}
	fmt.Printf(" %q: [\n%s\n ],\n", name, strings.Join(lines, ",\n"))
}

func line(v any) string {
	text, err := json.Marshal(v)
	check(err)
	return string(text)
}

func sha256Sum(data []byte) []byte {
	sum := sha256.Sum256(data)
	return sum[:]
}
