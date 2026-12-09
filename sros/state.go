package sros

import (
	"cmp"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"sort"
	"strings"
	"sync"

	goyang "github.com/openconfig/goyang/pkg/yang"
	"github.com/srl-labs/srpls/core"
	"github.com/srl-labs/srpls/yang"
)

// CommandStatePaths lists the state leaves of the config object on a line: [uri, content, line].
const CommandStatePaths = "srpls.statePaths"

var (
	stateMu     sync.Mutex
	stateModels = map[string]*yang.Model{} // by models directory
)

// stateModel loads nokia-state from dir once; it is only needed when someone asks.
func (s *SROS) stateModel(dir string) (*yang.Model, error) {
	stateMu.Lock()
	defer stateMu.Unlock()
	if ym := stateModels[dir]; ym != nil {
		return ym, nil
	}
	ym, err := yang.Load(dir, s.SkipDirs(), []string{"nokia-state"})
	if err != nil {
		return nil, err
	}
	stateModels[dir] = ym
	return ym, nil
}

func (s *SROS) handleStatePaths(args []any) (any, error) {
	if len(args) < 3 {
		return nil, errors.New("statePaths requires [uri, content, line]")
	}
	uri, _ := args[0].(string)
	content, _ := args[1].(string)
	line, ok := args[2].(float64)
	if !ok {
		return nil, errors.New("third argument must be a line number")
	}
	if s.DetectFormat(content) == core.FormatClassic {
		return nil, errors.New("state paths are for MD-CLI configs")
	}
	version, dir := core.NearestYangDir(s, core.DocumentVersions[uri])
	if dir == "" {
		return nil, errors.New("no SR OS YANG models")
	}
	parsed := s.ParseDocumentWithModel(content, core.NearestYangModel(s, version))
	pl, ok := parsed[int(line)]
	if !ok || len(pl.PathTokens) == 0 {
		return nil, errors.New("no config path on this line")
	}
	tokens := pl.PathTokens
	if pl.LeafName != "" { // a flat line names its object through one of its leaves
		tokens = tokens[:len(tokens)-1]
	}
	var below [][]string // config paths inside the object, for the list entries it has
	for _, p := range parsed {
		if len(p.PathTokens) > len(tokens) && slices.Equal(p.PathTokens[:len(tokens)], tokens) {
			below = append(below, p.PathTokens)
		}
	}
	st, err := s.stateModel(dir)
	if err != nil {
		return nil, err
	}
	return statePaths(st, tokens, below)
}

// statePath is one state leaf and its YANG type (counter64, enumeration, ...).
type statePath struct {
	Path string `json:"path"`
	Type string `json:"type"`
}

// statePaths maps a config path (configure port 1/1/c1/1) onto the state tree and lists every
// leaf below it: /state/port[port-id=1/1/c1/1]/oper-state, ... Lists further down get [key=*],
// and again with the keys of each entry the config has below the object (from the below paths).
func statePaths(st *yang.Model, tokens []string, below [][]string) ([]statePath, error) {
	root := st.Root["state"]
	if root == nil {
		return nil, errors.New("no state model")
	}
	e, real, wild, n := resolve(root, tokens)
	if n < len(tokens) {
		return nil, fmt.Errorf("%s has no state", "/"+strings.Join(tokens[:n+1], " "))
	}
	var leaves []statePath
	walkState(e, real, &leaves)

	// Each list entry below the object, as the wildcard path the leaves use and its real path.
	type entry struct{ wild, real string }
	var entries []entry
	seen := map[string]bool{}
	for _, b := range below {
		resolve(root, b, func(r, w string) {
			if len(r) > len(real) && !seen[r] {
				seen[r] = true
				entries = append(entries, entry{real + w[len(wild):], r})
			}
		})
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].real < entries[j].real })

	out := leaves
	for _, en := range entries {
		for _, l := range leaves {
			if rest, ok := strings.CutPrefix(l.Path, en.wild+"/"); ok {
				out = append(out, statePath{en.real + "/" + rest, l.Type})
			}
		}
	}
	return out, nil
}

// resolve follows config tokens (configure, list name, key values, ...) down the state tree as far
// as it goes: n tokens. real has the key values, wild has them as *; onList sees both at each list.
func resolve(e *goyang.Entry, tokens []string, onList ...func(real, wild string)) (*goyang.Entry, string, string, int) {
	real, wild := "/state", "/state"
	i := 1
	for ; i < len(tokens); i++ {
		name := strings.TrimPrefix(tokens[i], "/")
		child := dataChild(e, name)
		if child == nil {
			break
		}
		e = child
		real += "/" + name
		wild += "/" + name
		if e.IsList() {
			// Compound keys are written `v1 k2 v2`, some lists name the first key too (`mep md-admin-name "d" ...`).
			keys := strings.Fields(e.Key)
			for j, k := range keys {
				if i+1 < len(tokens) && tokens[i+1] == k && (j > 0 || len(keys) > 1) {
					i++ // the key's name, before its value
				}
				if i+1 >= len(tokens) {
					return e, real, wild, len(tokens)
				}
				i++
				real += "[" + k + "=" + strings.Trim(tokens[i], `"`) + "]"
				wild += "[" + k + "=*]"
			}
			for _, f := range onList {
				f(real, wild)
			}
		}
	}
	return e, real, wild, i
}

// dataChild finds a child by name, looking through choices and cases, which aren't in the data path.
func dataChild(e *goyang.Entry, name string) *goyang.Entry {
	if c := e.Dir[name]; c != nil && !c.IsChoice() && !c.IsCase() {
		return c
	}
	for _, c := range e.Dir {
		if c.IsChoice() || c.IsCase() {
			if d := dataChild(c, name); d != nil {
				return d
			}
		}
	}
	return nil
}

func walkState(e *goyang.Entry, prefix string, out *[]statePath) {
	names := make([]string, 0, len(e.Dir))
	for n := range e.Dir {
		names = append(names, n)
	}
	sort.Strings(names)
	for _, n := range names {
		c := e.Dir[n]
		p := prefix
		if !c.IsChoice() && !c.IsCase() { // choices and cases aren't in the data path
			p += "/" + n
		}
		switch {
		case c.Kind == goyang.LeafEntry:
			t := ""
			if c.Type != nil {
				t = c.Type.Name
			}
			if c.ListAttr != nil {
				t += "[]" // leaf-list
			}
			*out = append(*out, statePath{p, t})
		case c.IsList():
			for k := range strings.FieldsSeq(c.Key) {
				p += "[" + k + "=*]"
			}
			walkState(c, p, out)
		default:
			walkState(c, p, out)
		}
	}
}

// CommandStateLeaf describes one state node for the state view, with its type if a leaf: [uri, path].
const CommandStateLeaf = "srpls.stateLeaf"

// leafInfo is a state node's description and, for a leaf, its type.
type leafInfo struct {
	Description string    `json:"description,omitempty"`
	Units       string    `json:"units,omitempty"`
	Default     []string  `json:"default,omitempty"`
	Type        *typeInfo `json:"type,omitempty"`
}

// typeInfo is what values a YANG type accepts. Unions list their member types.
type typeInfo struct {
	Name     string     `json:"name"`
	Base     string     `json:"base"`
	Range    string     `json:"range,omitempty"`
	Length   string     `json:"length,omitempty"`
	Patterns []string   `json:"patterns,omitempty"`
	Enums    []string   `json:"enums,omitempty"` // enumeration names, or bits
	Fraction int        `json:"fractionDigits,omitempty"`
	Leafref  string     `json:"leafref,omitempty"`
	Identity string     `json:"identity,omitempty"`
	Union    []typeInfo `json:"union,omitempty"`
}

func describeType(t *goyang.YangType) typeInfo {
	ti := typeInfo{Name: t.Name, Base: t.Kind.String(), Patterns: t.Pattern, Fraction: t.FractionDigits, Leafref: t.Path}
	if len(t.Range) > 0 {
		ti.Range = t.Range.String()
	}
	if len(t.Length) > 0 {
		ti.Length = t.Length.String()
	}
	switch {
	case t.Enum != nil:
		ti.Enums = t.Enum.Names()
	case t.Bit != nil:
		ti.Enums = t.Bit.Names()
	}
	if t.IdentityBase != nil {
		ti.Identity = t.IdentityBase.Name
	}
	for _, u := range t.Type {
		ti.Union = append(ti.Union, describeType(u))
	}
	return ti
}

func (s *SROS) handleStateLeaf(args []any) (any, error) {
	if len(args) < 2 {
		return nil, errors.New("stateLeaf requires [uri, path]")
	}
	uri, _ := args[0].(string)
	path, _ := args[1].(string)
	_, dir := core.NearestYangDir(s, core.DocumentVersions[uri])
	if dir == "" {
		return nil, errors.New("no SR OS YANG models")
	}
	st, err := s.stateModel(dir)
	if err != nil {
		return nil, err
	}
	e := st.Root["state"]
	// "/state/port[port-id=1/1/c1/1]/oper-state" → state, port, oper-state: keys may hold slashes.
	elems := pathElem.FindAllStringSubmatch(path, -1)
	if e == nil || len(elems) == 0 || elems[0][1] != "state" {
		return nil, fmt.Errorf("%s is not a state path", path)
	}
	for _, m := range elems[1:] {
		if e = dataChild(e, m[1]); e == nil {
			return nil, fmt.Errorf("%s is not in the state model", path)
		}
	}
	if e.Type == nil { // a container or list
		return leafInfo{Description: e.Description}, nil
	}
	t := describeType(e.Type)
	return leafInfo{Description: e.Description, Units: cmp.Or(e.Units, e.Type.Units), Default: e.Default, Type: &t}, nil
}

var pathElem = regexp.MustCompile(`/([^/\[]+)(?:\[[^\]]*\])*`)
