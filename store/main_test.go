package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"testing/fstest"
)

func TestStore(t *testing.T) {
	plugins, err := load(files)
	if err != nil {
		t.Fatal(err)
	}
	handler, err := routes(plugins)
	if err != nil {
		t.Fatal(err)
	}
	get := func(path string, headers ...string) *httptest.ResponseRecorder {
		r := httptest.NewRequest("GET", path, nil)
		for i := 0; i+1 < len(headers); i += 2 {
			r.Header.Set(headers[i], headers[i+1])
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w
	}

	var index struct{ Plugins []map[string]any }
	if err := json.Unmarshal(get("/api/plugins").Body.Bytes(), &index); err != nil || len(index.Plugins) != len(plugins) {
		t.Fatalf("index: %v, %d plugins", err, len(index.Plugins))
	}
	if _, ok := index.Plugins[0]["main"]; ok {
		t.Error("the index has sources")
	}
	for _, p := range plugins {
		var got Plugin
		if err := json.Unmarshal(get("/api/plugins/"+p.ID).Body.Bytes(), &got); err != nil || got.Main != p.Main || got.Main == "" {
			t.Errorf("%s: %v", p.ID, err)
		}
		if w := get("/plugins/" + p.ID); w.Code != 200 || !strings.Contains(w.Body.String(), p.Name) {
			t.Errorf("page of %s: %d", p.ID, w.Code)
		}
	}
	for path, want := range map[string]int{"/": 200, "/docs": 200, "/style.css": 200, "/health": 200, "/plugins/none": 404, "/api/plugins/none": 404, "/plugins/tasks/main.js": 404} {
		if w := get(path); w.Code != want {
			t.Errorf("%s: %d, want %d", path, w.Code, want)
		}
	}
	for query, want := range map[string]string{"": "all", "TASKS": "tasks", "code+pie": "charts", "tasks+pie": "", "%3Cb%3E": ""} {
		body := get("/?q=" + query).Body.String()
		for _, p := range plugins {
			if got := strings.Contains(body, `"/plugins/`+p.ID+`"`); got != (want == "all" || want == p.ID) {
				t.Errorf("search %q: %s is %v", query, p.ID, got)
			}
		}
		if strings.Contains(body, "<b>") {
			t.Error("the query is not escaped")
		}
	}
	if w := get("/", "If-None-Match", get("/").Header().Get("ETag")); w.Code != http.StatusNotModified {
		t.Errorf("unchanged page: %d", w.Code)
	}
}

func TestBadPlugins(t *testing.T) {
	good := `{"id":"a","name":"A","version":"1","description":"d","author":"x"}`
	for name, test := range map[string]struct{ folder, manifest, err string }{
		"good":       {"a", good, ""},
		"folder":     {"b", good, "id must be"},
		"permission": {"a", strings.Replace(good, `"id"`, `"permissions":["root"],"id"`, 1), "no permission"},
		"typo":       {"a", strings.Replace(good, `"id"`, `"permisions":[],"id"`, 1), "unknown field"},
		"author":     {"a", strings.Replace(good, `"x"`, `""`, 1), "are needed"},
	} {
		_, err := load(fstest.MapFS{
			"plugins/" + test.folder + "/manifest.json": {Data: []byte(test.manifest)},
			"plugins/" + test.folder + "/main.js":       {Data: []byte("x")},
		})
		if (err == nil) != (test.err == "") || err != nil && !strings.Contains(err.Error(), test.err) {
			t.Errorf("%s: %v", name, err)
		}
	}
}
