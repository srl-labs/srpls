package sros

import (
	"fmt"
	"maps"
	"net"
	"net/netip"
	"regexp"
	"strconv"
	"strings"
)

var (
	mapTokenRe = regexp.MustCompile(`"(?:[^"\\]|\\.)*"|\S+`)
	mapSlotRe  = regexp.MustCompile(`<(\w+)(?::([\w-]+))?(\.\.\.)?>`)
	mapOptRe   = regexp.MustCompile(` \[[a-z][^\]]*\]`)
)

// mapRule is a rule read from its text: `<classic statement> [-> <md> ; <md> ...]`.
//
//   - No `->`: reads the same in MD. `-> -`: not in MD. `-> ?`: can't be converted. No rule at all: copied as
//     written, with a bare flag `x` as `x true` and `no x` as `x false`. `create` is ignored.
//   - The first MD item is where the statement lives, and its children go under it; later items are relative
//     to it. `.` is where the parent lives, `/x` is from /configure, `//x` outside it, and each `../` climbs
//     one classic level.
//   - `<x>` is one token, `<ip>/<len>` splits one, `<x...>` is the rest: an MD line for each, or all in one as
//     `[<x>]`, quoted as `["<x>"]`. Slots carry down to children. `<c:customer>` is the name of customer <c>;
//     slotValue has the other conversions. Quotes are kept, except inside a quoted MD token.
//   - `x [y <a>] [z]` is x with any of these options, in any order. MD items with <a> in them are left out
//     when y isn't there, and so are those written `?z ...` when z isn't.
//   - `x ...` is x with any arguments or none, for the rules under it: it doesn't say how x itself reads.
//   - `x {}` is a list entry or container with nothing set. `!x` takes back a line already written.
type mapRule struct {
	pat  []patToken
	outs []string // nil: reads the same in MD
}

// asRule is n's text as a rule, parsed the first time.
func (n *node) asRule() *mapRule {
	if r := n.rule.Load(); r != nil {
		return r
	}
	pat, outs, mapped := strings.Cut(n.text, " -> ")
	r := &mapRule{pat: parsePattern(pat)}
	if mapped {
		r.outs = strings.Split(outs, " ; ")
	}
	n.rule.Store(r)
	return r
}

// mayMatch is a cheap look at the first word, before a rule is parsed.
func (n *node) mayMatch(word string) bool {
	first, _, _ := strings.Cut(n.text, " ")
	return first == word || strings.Contains(first, "<")
}

// patToken matches one classic token, or with rest all the remaining ones.
type patToken struct {
	word string         // a literal, when rx is nil
	rx   *regexp.Regexp // its named groups are captures
	rest string         // the `<name...>` capture
	any  bool           // the rest, if there is any
	opts [][]patToken   // the last one only: groups that may be there, in any order
}

// captures hold what the slots matched, as written in classic (quotes kept).
type captures map[string][]string

func parsePattern(pat string) []patToken {
	var out []patToken
	var opts [][]patToken
	pat = mapOptRe.ReplaceAllStringFunc(pat, func(g string) string {
		opts = append(opts, parsePattern(g[2:len(g)-1]))
		return ""
	})
	for _, t := range mapTokenRe.FindAllString(pat, -1) {
		if t == "..." {
			out = append(out, patToken{any: true})
			continue
		}
		locs := mapSlotRe.FindAllStringSubmatchIndex(t, -1)
		if locs == nil {
			out = append(out, patToken{word: t})
			continue
		}
		if locs[0][6] >= 0 {
			out = append(out, patToken{rest: t[locs[0][2]:locs[0][3]]})
			continue
		}
		rx, at := "^", 0
		for _, l := range locs {
			rx += regexp.QuoteMeta(t[at:l[0]]) + "(?P<" + t[l[2]:l[3]] + ">.+)"
			at = l[1]
		}
		out = append(out, patToken{rx: regexp.MustCompile(rx + regexp.QuoteMeta(t[at:]) + "$")})
	}
	if opts != nil {
		out = append(out, patToken{opts: opts})
	}
	return out
}

// match returns what toks put in r's slots, on top of caps from the enclosing statements.
func (r *mapRule) match(toks []string, caps captures) (captures, bool) {
	got := maps.Clone(caps)
	for i, p := range r.pat {
		if p.any {
			return got, true
		}
		if p.opts != nil {
			return matchOptions(p.opts, toks[min(i, len(toks)):], got)
		}
		if i >= len(toks) {
			return nil, false
		}
		if p.rest != "" { // all of them but what the pattern has after it
			after := r.pat[i+1:]
			n := len(toks) - len(after)
			if n <= i {
				return nil, false
			}
			got[p.rest] = toks[i:n]
			return (&mapRule{pat: after}).match(toks[n:], got)
		}
		if p.rx == nil {
			if p.word != toks[i] {
				return nil, false
			}
			continue
		}
		m := p.rx.FindStringSubmatch(toks[i])
		if m == nil {
			return nil, false
		}
		for j, name := range p.rx.SubexpNames() {
			if name != "" {
				got[name] = []string{m[j]}
			}
		}
	}
	return got, len(toks) == len(r.pat)
}

// matchOptions takes toks as any of the groups, each at most once. One that's missing empties its
// slots, so that what an enclosing statement has in them isn't used; one that's there is `?keyword`.
func matchOptions(groups [][]patToken, toks []string, got captures) (captures, bool) {
	for _, g := range groups {
		got["?"+g[0].word] = []string{}
		for _, p := range g {
			if p.rx != nil {
				for _, name := range p.rx.SubexpNames()[1:] {
					got[name] = []string{}
				}
			}
		}
	}
next:
	for len(toks) > 0 {
		for _, g := range groups {
			if len(g) > len(toks) || len(got["?"+g[0].word]) > 0 {
				continue
			}
			if caps, ok := (&mapRule{pat: g}).match(toks[:len(g)], got); ok {
				got, toks = caps, toks[len(g):]
				got["?"+g[0].word] = []string{g[0].word}
				continue next
			}
		}
		return nil, false
	}
	return got, true
}

// missing tells if an MD template is about an option that isn't there.
func missing(tpl string, caps captures) bool {
	for _, m := range mapSlotRe.FindAllStringSubmatch(tpl, -1) {
		if vals, ok := caps[m[1]]; ok && len(vals) == 0 {
			return true
		}
	}
	return false
}

// fillTemplate puts captures into an MD template: one line per value of a `<x...>` slot,
// or all of them in one inside brackets.
func fillTemplate(tpl string, caps captures, names map[string]string) []string {
	for _, m := range mapSlotRe.FindAllStringSubmatch(tpl, -1) {
		vals := caps[m[1]]
		if q := `["` + m[0] + `"]`; len(vals) > 0 && strings.Contains(tpl, q) { // each value in quotes
			list := make([]string, len(vals))
			for i, v := range vals {
				list[i] = `"` + unquote(v) + `"`
			}
			out := fillTemplate(strings.Replace(tpl, q, "\x00", 1), caps, names)
			for i := range out {
				out[i] = strings.Replace(out[i], "\x00", "["+strings.Join(list, " ")+"]", 1)
			}
			return out
		}
		if len(vals) < 2 || m[2] == "units" || m[2] == "minutes" || m[2] == "hex" {
			continue
		}
		one := func(v string) captures {
			c := maps.Clone(caps)
			c[m[1]] = []string{v}
			return c
		}
		if strings.Contains(tpl, "["+m[0]+"]") {
			return fillTemplate(tpl, one(strings.Join(vals, " ")), names)
		}
		if m[2] == "pairs" && len(vals)%2 == 0 {
			var pairs []string
			for i := 0; i < len(vals); i += 2 {
				pairs = append(pairs, vals[i]+" "+vals[i+1])
			}
			vals = pairs
		}
		var out []string
		for _, v := range vals {
			out = append(out, fillTemplate(tpl, one(v), names)...)
		}
		return out
	}
	toks := mapTokenRe.FindAllString(tpl, -1)
	for i, t := range toks {
		toks[i] = mapSlotRe.ReplaceAllStringFunc(t, func(slot string) string {
			m := mapSlotRe.FindStringSubmatch(slot)
			if len(caps[m[1]]) == 0 {
				return slot
			}
			v := slotValue(m[1], m[2], caps)
			if n := names[m[2]+" "+unquote(v)]; m[2] != "" && n != "" {
				v = n
			}
			if strings.HasPrefix(t, `"`) {
				v = unquote(v)
			}
			return v
		})
	}
	return []string{strings.Join(toks, " ")}
}

// slotValue is what the slot `<name:kind>` holds, converted to what MD has.
func slotValue(name, kind string, caps captures) string {
	vals := caps[name]
	v := vals[0]
	switch kind {
	case "units":
		return sumUnits(vals)
	case "minutes":
		sum := sumUnits(vals)
		if n, err := strconv.Atoi(sum); err == nil {
			return strconv.Itoa(n / 60)
		}
		return sum
	case "kb":
		if n, err := strconv.Atoi(v); err == nil {
			return strconv.Itoa(n * 1024)
		}
	case "bare":
		return unquote(v)
	case "dec":
		if n, err := strconv.ParseInt(v, 0, 64); err == nil {
			return strconv.FormatInt(n, 10)
		}
	case "lower":
		return strings.ToLower(v)
	case "hex":
		return hexString(vals)
	case "masklen":
		if ip := net.ParseIP(v).To4(); ip != nil {
			if n, bits := net.IPMask(ip).Size(); bits > 0 {
				return strconv.Itoa(n)
			}
		}
	}
	if slot, ok := strings.CutPrefix(kind, "last-"); ok && len(caps[slot]) > 0 {
		if n, err := strconv.Atoi(v); err == nil {
			start, _ := strconv.Atoi(caps[slot][0])
			return strconv.Itoa(start + n - 1)
		}
	}
	return v
}

var classicUnits = map[string]int{
	"days": 86400,
	"hrs":  3600,
	"min":  60,
	"sec":  1,
	"tbps": 1000000000,
	"gbps": 1000000,
	"mbps": 1000,
	"kbps": 1,
}

// sumUnits adds up `hrs 1 min 30`: MD has plain seconds (or kbps). Anything else is left as it is.
func sumUnits(vals []string) string {
	sum := 0
	for i := 0; i < len(vals); i += 2 {
		unit, ok := classicUnits[vals[i]]
		if !ok || i+1 == len(vals) {
			return strings.Join(vals, " ")
		}
		n, err := strconv.Atoi(vals[i+1])
		if err != nil {
			return strings.Join(vals, " ")
		}
		sum += unit * n
	}
	return strconv.Itoa(sum)
}

// hexString is IP addresses as one hex string, or a number in hex. Anything else is left as it is.
func hexString(vals []string) string {
	out := "0x"
	for _, v := range vals {
		if ip, err := netip.ParseAddr(v); err == nil {
			out += fmt.Sprintf("%x", ip.AsSlice())
		} else if n, err := strconv.Atoi(v); err == nil {
			out += strconv.FormatInt(int64(n), 16)
		} else {
			return strings.Join(vals, " ")
		}
	}
	return out
}

func unquote(s string) string {
	if len(s) > 1 && s[0] == '"' && s[len(s)-1] == '"' {
		return s[1 : len(s)-1]
	}
	return s
}
