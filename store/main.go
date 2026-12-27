// The plugin store of Noted: a website for people and a JSON API for the app. The plugins are the folders in
// plugins/, built into the program, so a new one is published by adding its folder and deploying.
package main

import (
	"bytes"
	"cmp"
	"context"
	"crypto/sha256"
	"embed"
	"encoding/json"
	"errors"
	"fmt"
	"html/template"
	"io/fs"
	"log"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"regexp"
	"slices"
	"strings"
	"syscall"
	"time"
)

//go:embed plugins
var files embed.FS

//go:embed pages
var pages embed.FS

// Plugin is a manifest.json, with main.js where the app installs it from.
type Plugin struct {
	ID          string   `json:"id"`
	Name        string   `json:"name"`
	Version     string   `json:"version"`
	Description string   `json:"description"`
	Author      string   `json:"author"`
	Permissions []string `json:"permissions"`
	Main        string   `json:"main,omitempty"`
}

// The same as in Noted's src/plugins.rs.
var permissions = map[string]string{
	"notes:read":  "Read all your notes",
	"notes:write": "Change and create notes",
	"network":     "Use the internet and your local network, and send what it can read there",
}

var validID = regexp.MustCompile(`^[a-z0-9-]{1,40}$`)

const maxSource = 1 << 20

// load reads and checks every plugin, sorted by name.
func load(files fs.FS) ([]Plugin, error) {
	folders, err := fs.ReadDir(files, "plugins")
	if err != nil {
		return nil, err
	}
	var plugins []Plugin
	for _, folder := range folders {
		p, err := read(files, folder.Name())
		if err != nil {
			return nil, fmt.Errorf("plugins/%s: %w", folder.Name(), err)
		}
		plugins = append(plugins, p)
	}
	slices.SortFunc(plugins, func(a, b Plugin) int { return cmp.Compare(strings.ToLower(a.Name), strings.ToLower(b.Name)) })
	return plugins, nil
}

func read(files fs.FS, id string) (p Plugin, err error) {
	manifest, err := fs.ReadFile(files, "plugins/"+id+"/manifest.json")
	if err != nil {
		return p, err
	}
	source, err := fs.ReadFile(files, "plugins/"+id+"/main.js")
	if err != nil {
		return p, err
	}
	d := json.NewDecoder(bytes.NewReader(manifest))
	d.DisallowUnknownFields()
	if err := d.Decode(&p); err != nil {
		return p, fmt.Errorf("manifest.json: %w", err)
	}
	switch {
	case p.ID != id || !validID.MatchString(id):
		return p, errors.New("the id must be the folder's name, of a-z, 0-9 and -")
	case p.Name == "" || p.Version == "" || p.Description == "" || p.Author == "":
		return p, errors.New("name, version, description and author are needed")
	case p.Main != "":
		return p, errors.New("the source goes in main.js, not in the manifest")
	case len(source) > maxSource:
		return p, errors.New("main.js is larger than 1 MB")
	}
	for _, name := range p.Permissions {
		if permissions[name] == "" {
			return p, fmt.Errorf("there is no permission %q", name)
		}
	}
	if p.Permissions == nil {
		p.Permissions = []string{}
	}
	p.Main = string(source)
	return p, nil
}

// search returns the plugins with every word of the query in their name or description, as Noted's plugins page does.
func search(plugins []Plugin, query string) []Plugin {
	words := strings.Fields(strings.ToLower(query))
	var found []Plugin
	for _, p := range plugins {
		text := strings.ToLower(p.Name + " " + p.Description)
		if !slices.ContainsFunc(words, func(word string) bool { return !strings.Contains(text, word) }) {
			found = append(found, p)
		}
	}
	return found
}

// page serves bytes that only change with a deploy.
func page(contentType string, body []byte) http.HandlerFunc {
	tag := fmt.Sprintf(`"%x"`, sha256.Sum256(body))
	return func(w http.ResponseWriter, r *http.Request) {
		h := w.Header()
		h.Set("Content-Type", contentType)
		h.Set("ETag", tag)
		// Always asks whether it changed, so an update is seen at once.
		h.Set("Cache-Control", "no-cache")
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("Content-Security-Policy", "default-src 'none'; style-src 'self'; img-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'")
		http.ServeContent(w, r, "", time.Time{}, bytes.NewReader(body))
	}
}

// routes prepares every answer but the search once, as nothing changes while the store runs.
func routes(plugins []Plugin) (http.Handler, error) {
	tmpl, err := template.New("").Funcs(template.FuncMap{"can": func(name string) string { return permissions[name] }}).ParseFS(pages, "pages/*.html")
	if err != nil {
		return nil, err
	}
	mux := http.NewServeMux()
	html := func(pattern, name string, data any) error {
		var b bytes.Buffer
		if err := tmpl.ExecuteTemplate(&b, name, data); err != nil {
			return err
		}
		mux.HandleFunc(pattern, page("text/html; charset=utf-8", b.Bytes()))
		return nil
	}
	api := func(pattern string, data any) error {
		b, err := json.Marshal(data)
		if err != nil {
			return err
		}
		mux.HandleFunc(pattern, page("application/json", b))
		return nil
	}

	style, err := pages.ReadFile("pages/style.css")
	if err != nil {
		return nil, err
	}
	logo, err := pages.ReadFile("pages/logo.svg")
	if err != nil {
		return nil, err
	}
	mux.HandleFunc("GET /style.css", page("text/css; charset=utf-8", style))
	mux.HandleFunc("GET /logo.svg", page("image/svg+xml", logo))
	mux.HandleFunc("GET /health", func(w http.ResponseWriter, _ *http.Request) { fmt.Fprintln(w, "ok") })

	listed := make([]Plugin, 0, len(plugins))
	for _, p := range plugins {
		err := errors.Join(html("GET /plugins/"+p.ID, "plugin.html", p), api("GET /api/plugins/"+p.ID, p))
		if err != nil {
			return nil, err
		}
		p.Main = ""
		listed = append(listed, p)
	}
	mux.HandleFunc("GET /{$}", func(w http.ResponseWriter, r *http.Request) {
		query := r.FormValue("q")
		var b bytes.Buffer
		if err := tmpl.ExecuteTemplate(&b, "index.html", map[string]any{"Query": query, "Plugins": search(listed, query)}); err != nil {
			slog.Error("index", "error", err)
			http.Error(w, "Something went wrong", http.StatusInternalServerError)
			return
		}
		page("text/html; charset=utf-8", b.Bytes())(w, r)
	})
	return mux, errors.Join(
		html("GET /docs", "docs.html", nil),
		api("GET /api/plugins", map[string]any{"plugins": listed}),
	)
}

func main() {
	plugins, err := load(files)
	if err != nil {
		log.Fatal(err)
	}
	handler, err := routes(plugins)
	if err != nil {
		log.Fatal(err)
	}
	server := &http.Server{
		Addr:              ":" + cmp.Or(os.Getenv("PORT"), "8080"),
		Handler:           handler,
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       10 * time.Second,
		WriteTimeout:      30 * time.Second,
		IdleTimeout:       2 * time.Minute,
	}
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, os.Interrupt)
	defer stop()
	done := make(chan struct{})
	go func() {
		defer close(done)
		<-ctx.Done()
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		defer cancel()
		if err := server.Shutdown(ctx); err != nil {
			slog.Error("shutdown", "error", err)
		}
	}()
	slog.Info("listening", "addr", server.Addr, "plugins", len(plugins))
	if err := server.ListenAndServe(); !errors.Is(err, http.ErrServerClosed) {
		log.Fatal(err)
	}
	<-done
}
