package core

import (
	"sync"

	"github.com/srl-labs/srpls/yang"
)

var (
	Registry   []Language
	YangModels = make(map[string]*yang.Model) // by language:version; guarded by yangMu

	// Request handlers write YangModels while diagnostics goroutines read it.
	yangMu sync.RWMutex
	// loadMu serializes loads; loadedDirs lets versions that fall back to one directory share its model.
	loadMu     sync.Mutex
	loadedDirs = map[string]*yang.Model{}
)

func Register(l Language) {
	// Set Owner so DefaultLanguage methods can access the outer type's interfaces.
	type ownable interface{ SetOwner(Language) }
	if o, ok := l.(ownable); ok {
		o.SetOwner(l)
	}
	Registry = append(Registry, l)
}

func FilterRegistry(name string) {
	for _, l := range Registry {
		if l.Name() == name {
			Registry = []Language{l}
			return
		}
	}
}

func GetLanguage(name string) Language {
	for _, l := range Registry {
		if l.Name() == name {
			return l
		}
	}
	return nil
}

func GetYangModel(l Language, version string) *yang.Model {
	yangMu.RLock()
	defer yangMu.RUnlock()
	if version != "" {
		return YangModels[l.Name()+":"+version]
	}
	return YangModels[l.Name()]
}

func SetYangModel(langName, version string, ym *yang.Model) {
	yangMu.Lock()
	defer yangMu.Unlock()
	if version == "" {
		YangModels[langName] = ym
	} else {
		YangModels[langName+":"+version] = ym
	}
}

// LoadYangDir loads l's models in dir, once: the model is big, and several versions can use one directory.
func LoadYangDir(l Language, dir string) (*yang.Model, error) {
	loadMu.Lock()
	defer loadMu.Unlock()
	if ym := loadedDirs[dir]; ym != nil {
		return ym, nil
	}
	ym, err := yang.Load(dir, l.SkipDirs(), l.RootModules())
	if err != nil {
		return nil, err
	}
	loadedDirs[dir] = ym
	return ym, nil
}
