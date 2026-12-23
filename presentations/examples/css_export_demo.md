---
title: CSS Export Demo
theme: nord
---

# CSS Export Demo

How to use `--export-css` to brand exported slides.

---

# What It Does

The `--export-css` flag embeds a custom stylesheet into the exported HTML.

```bash
ostendo deck.md --export html \
  --export-css my-theme.css \
  -o deck.html
```

- CSS is injected verbatim before `</style>`
- Works with `--export html` (and `--export pdf` via the HTML pipeline)

---

# Try It Yourself

```bash
cat > brand.css << 'CSS'
body { background: #fff; color: #333; }
.slide h1 { color: #e60000; }
CSS

ostendo css_export_demo.md --export html \
  --export-css brand.css -o branded.html

# Compare without it:
ostendo css_export_demo.md --export html -o default.html
```
