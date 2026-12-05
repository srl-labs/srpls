package core

import (
	"slices"
	"strings"

	"github.com/srl-labs/srpls/utils"
)

// isClassic: classic blocks always close with `exit`; MD-CLI never uses it and opens blocks with `{`.
// `info flat` output without a leading `/` has neither, so it is not classic.
// Stops at the first `{` block, so a brace document costs only its first lines.
// Comments and `echo` lines are skipped, as parseClassic does.
func (d *DefaultLanguage) isClassic(content string) bool {
	exit := false
	for line := range strings.Lines(content) {
		t := strings.TrimSpace(line)
		if d.IsComment(t) || strings.HasPrefix(t, "echo ") {
			continue
		}
		if strings.HasSuffix(t, "{") {
			return false
		}
		exit = exit || t == "exit" || t == "exit all"
	}
	return exit
}

// parseClassic parses SR OS classic CLI config, where blocks are scoped by
// indentation and closed by `exit`. Blocks missing their `exit` are closed
// when indentation returns to their level.
func (d *DefaultLanguage) parseClassic(content string) ([]*blockRange, map[int]ParsedLine) {
	lines := strings.Split(content, "\n")
	parsed := make(map[int]ParsedLine)
	var roots []*blockRange

	type frame struct {
		br     *blockRange
		indent int
		depth  int
	}
	var stack []frame
	var path []string
	last := 0

	skip := func(t string) bool {
		return t == "" || d.IsComment(t) || strings.HasPrefix(t, "echo ")
	}
	pop := func(end int) {
		f := stack[len(stack)-1]
		f.br.endLine = end
		path = path[:f.depth]
		stack = stack[:len(stack)-1]
	}
	next := func(i int) int {
		for j := i + 1; j < len(lines); j++ {
			if !skip(strings.TrimSpace(lines[j])) {
				return j
			}
		}
		return -1
	}

	for i, line := range lines {
		t := strings.TrimSpace(line)
		if skip(t) {
			continue
		}
		indent := utils.LineIndent(line)

		for len(stack) > 0 && stack[len(stack)-1].indent > indent {
			pop(last)
		}
		if t == "exit all" {
			for len(stack) > 0 {
				pop(i)
			}
			last = i
			continue
		}
		if t == "exit" {
			if len(stack) > 0 {
				pop(i)
			}
			last = i
			continue
		}
		if len(stack) > 0 && stack[len(stack)-1].indent == indent {
			pop(last)
		}
		last = i

		tokens := TokenizeLine(t)
		var parent *blockRange
		if len(stack) > 0 {
			parent = stack[len(stack)-1].br
		}

		// A block is followed by deeper lines, or by an `exit` at its own indent (empty block).
		isBlock := false
		if j := next(i); j >= 0 {
			nt, ni := strings.TrimSpace(lines[j]), utils.LineIndent(lines[j])
			isBlock = ni > indent || (nt == "exit" && ni == indent)
		}

		if isBlock {
			br := &blockRange{name: t, startLine: i, endLine: i}
			if parent != nil {
				parent.children = append(parent.children, br)
			} else {
				roots = append(roots, br)
			}
			depth := len(path)
			path = append(path, tokens...)
			parsed[i] = ParsedLine{PathTokens: slices.Clone(path), ParentDepth: depth, LineText: line}
			stack = append(stack, frame{br: br, indent: indent, depth: depth})
			continue
		}

		value := strings.TrimSpace(t[len(tokens[0]):])
		parsed[i] = ParsedLine{
			PathTokens:  append(slices.Clone(path), tokens[0]),
			ParentDepth: len(path),
			LeafName:    tokens[0],
			LeafValue:   value,
			LineText:    line,
		}
		if parent != nil {
			parent.leaves = append(parent.leaves, leafEntry{name: tokens[0], value: value, line: i})
		}
	}
	for len(stack) > 0 {
		pop(last)
	}
	return roots, parsed
}

// encodeClassic emits semantic tokens from the classic parse alone (no YANG):
// block words as keywords, leaf names as properties, quoted text as strings.
func encodeClassic(lang Language, content string) []uint32 {
	var enc tokenEncoder
	parsed := lang.ParseDocument(content)
	for i, line := range strings.Split(content, "\n") {
		t := strings.TrimSpace(line)
		if t == "" {
			continue
		}
		col := utils.LineIndent(line)
		if lang.IsComment(t) || strings.HasPrefix(t, "echo ") {
			enc.add(uint32(i), uint32(col), uint32(len(t)), tokenComment)
			continue
		}
		pl, ok := parsed[i]
		if !ok && t != "exit" && t != "exit all" {
			continue
		}
		first, rest := tokenContainer, tokenKey
		if pl.LeafName != "" {
			first, rest = tokenLeaf, tokenValue
		}
		pos := col
		for j, tok := range TokenizeLine(t) {
			pos += strings.Index(line[pos:], tok)
			typ := rest
			switch {
			case j == 0:
				typ = first
			case strings.HasPrefix(tok, `"`):
				typ = tokenString
			}
			enc.add(uint32(i), uint32(pos), uint32(len(tok)), typ)
			pos += len(tok)
		}
	}
	if enc.data == nil {
		return []uint32{}
	}
	return enc.data
}
