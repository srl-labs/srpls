package yang

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"

	goyang "github.com/openconfig/goyang/pkg/yang"
	"github.com/tliron/commonlog"
)

type Model struct {
	Root map[string]*goyang.Entry

	modules *goyang.Modules // every file parsed, for Extra
	mu      sync.Mutex
	extra   map[string]map[string]*goyang.Entry
}

// Extra returns the top-level nodes of the modules named by prefix, which Root leaves out (SR OS
// state, for one). They are built once, from the modules Load already parsed: parsing the files again
// would cost as much as the model itself.
func (m *Model) Extra(prefix string) map[string]*goyang.Entry {
	m.mu.Lock()
	defer m.mu.Unlock()
	if root, ok := m.extra[prefix]; ok {
		return root
	}
	var root map[string]*goyang.Entry
	if m.modules != nil {
		root = buildRoot(m.modules, []string{prefix})
	}
	if m.extra == nil {
		m.extra = map[string]map[string]*goyang.Entry{}
	}
	m.extra[prefix] = root
	return root
}

func Load(modelsDir string, skipDirs map[string]bool, rootModules []string) (*Model, error) {
	log := commonlog.GetLogger("")

	yangFiles, dirs, err := collectYangFiles(modelsDir, skipDirs)
	if err != nil {
		return nil, fmt.Errorf("walking models dir: %w", err)
	}
	log.Infof("found %d .yang files in %d directories", len(yangFiles), len(dirs))

	ms := parseModules(log, yangFiles, dirs)
	processModules(log, ms)

	root := buildRoot(ms, rootModules)
	log.Infof("schema loaded: %d top-level nodes", len(root))
	return &Model{Root: root, modules: ms}, nil
}

func collectYangFiles(modelsDir string, skipDirs map[string]bool) ([]string, map[string]bool, error) {
	dirs := make(map[string]bool)
	var yangFiles []string

	err := filepath.WalkDir(modelsDir, func(path string, d os.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		if d.IsDir() && skipDirs[d.Name()] {
			return filepath.SkipDir
		}
		if !d.IsDir() && strings.HasSuffix(d.Name(), ".yang") {
			yangFiles = append(yangFiles, path)
			dirs[filepath.Dir(path)] = true
		}
		return nil
	})
	return yangFiles, dirs, err
}

func parseModules(log commonlog.Logger, yangFiles []string, dirs map[string]bool) *goyang.Modules {
	ms := goyang.NewModules()
	for dir := range dirs {
		ms.AddPath(dir)
	}
	for _, f := range yangFiles {
		data, err := os.ReadFile(f)
		if err != nil {
			log.Warningf("reading %s: %v", f, err)
			continue
		}
		err = ms.Parse(string(data), f)
		if err != nil {
			// goyang does not know `must` under an action's `input` or `output` (YANG 1.1), and gives
			// up on the whole module. Those constraints say nothing about config, so parse without them.
			if stripped := withoutIOMusts(string(data), f); stripped != "" {
				err = ms.Parse(stripped, f)
			}
		}
		if err != nil {
			log.Warningf("parsing %s: %v", f, err)
		}
	}
	return ms
}

// withoutIOMusts returns the module source with every `must` statement that sits directly in an
// `input` or `output` removed, or "" if there is none to remove.
func withoutIOMusts(data, path string) string {
	statements, err := goyang.Parse(data, path)
	if err != nil {
		return ""
	}
	lines := strings.SplitAfter(data, "\n")
	offset := make([]int, len(lines)+1)
	for i, l := range lines {
		offset[i+1] = offset[i] + len(l)
	}
	type span struct{ from, to int }
	var cuts []span
	var visit func(s *goyang.Statement)
	visit = func(s *goyang.Statement) {
		for _, c := range s.SubStatements() {
			if c.Keyword == "must" && (s.Keyword == "input" || s.Keyword == "output") {
				// Location is `file:line:col`, both counted from 1.
				var line, col int
				loc := c.Location()
				if _, err := fmt.Sscanf(loc[strings.LastIndex(loc[:strings.LastIndex(loc, ":")], ":")+1:], "%d:%d", &line, &col); err == nil && line >= 1 && line <= len(lines) {
					from := offset[line-1] + col - 1
					if to := statementEnd(data, from); to > from {
						cuts = append(cuts, span{from, to})
					}
				}
				continue
			}
			visit(c)
		}
	}
	for _, s := range statements {
		visit(s)
	}
	if len(cuts) == 0 {
		return ""
	}
	var out strings.Builder
	last := 0
	for _, c := range cuts {
		if c.from < last {
			continue
		}
		out.WriteString(data[last:c.from])
		last = c.to
	}
	out.WriteString(data[last:])
	return out.String()
}

// statementEnd returns the offset just past the statement starting at from: its `;`, or the `}`
// closing its block. Quoted strings and comments may hold any of those characters.
func statementEnd(data string, from int) int {
	depth := 0
	for i := from; i < len(data); i++ {
		switch c := data[i]; {
		case c == '"':
			for i++; i < len(data) && data[i] != '"'; i++ {
				if data[i] == '\\' {
					i++
				}
			}
		case c == '\'':
			for i++; i < len(data) && data[i] != '\''; i++ {
			}
		case c == '/' && strings.HasPrefix(data[i:], "//"):
			for ; i < len(data) && data[i] != '\n'; i++ {
			}
		case c == '/' && strings.HasPrefix(data[i:], "/*"):
			end := strings.Index(data[i:], "*/")
			if end < 0 {
				return -1
			}
			i += end + 1
		case c == '{':
			depth++
		case c == '}':
			depth--
			if depth == 0 {
				return i + 1
			}
		case c == ';' && depth == 0:
			return i + 1
		}
	}
	return -1
}

func processModules(log commonlog.Logger, ms *goyang.Modules) {
	defer func() {
		if r := recover(); r != nil {
			log.Warningf("goyang panicked during Process(): %v", r)
		}
	}()
	errs := ms.Process()
	for _, err := range errs {
		log.Warningf("process: %v", err)
	}
}

func buildRoot(ms *goyang.Modules, rootModules []string) map[string]*goyang.Entry {
	root := make(map[string]*goyang.Entry)
	for _, mod := range ms.Modules {
		if mod == nil || !matchesRootModules(mod.Name, rootModules) {
			continue
		}
		entry := toEntry(mod)
		if entry == nil || entry.Dir == nil {
			continue
		}
		for name, child := range entry.Dir {
			if child == nil {
				continue
			}
			mergeEntry(root, name, child)
		}
	}
	return root
}

// toEntry builds the schema tree of a module. goyang panics on a module that depends on one it
// could not parse; such a module is left out instead of taking the server down.
func toEntry(mod *goyang.Module) (entry *goyang.Entry) {
	defer func() {
		if r := recover(); r != nil {
			commonlog.GetLogger("").Warningf("skipping module %s: %v", mod.Name, r)
			entry = nil
		}
	}()
	return goyang.ToEntry(mod)
}

func mergeEntry(root map[string]*goyang.Entry, name string, child *goyang.Entry) {
	existing, ok := root[name]
	if !ok {
		root[name] = child
		return
	}
	if len(child.Dir) > len(existing.Dir) {
		for k, v := range existing.Dir {
			if _, has := child.Dir[k]; !has {
				child.Dir[k] = v
			}
		}
		root[name] = child
	} else if child.Dir != nil {
		for k, v := range child.Dir {
			if _, has := existing.Dir[k]; !has {
				existing.Dir[k] = v
			}
		}
	}
}

func matchesRootModules(modName string, prefixes []string) bool {
	if len(prefixes) == 0 {
		return true
	}
	for _, p := range prefixes {
		if strings.HasPrefix(modName, p) {
			return true
		}
	}
	return false
}

func FlattenChoices(entries map[string]*goyang.Entry) map[string]*goyang.Entry {
	result := make(map[string]*goyang.Entry)
	for name, entry := range entries {
		if entry.ReadOnly() {
			// ignore state yang entries (config false;)
			continue
		}
		if entry.Kind == goyang.ChoiceEntry || entry.Kind == goyang.CaseEntry {
			for k, v := range FlattenChoices(entry.Dir) {
				result[k] = v
			}
		} else {
			result[name] = entry
		}
	}
	return result
}
