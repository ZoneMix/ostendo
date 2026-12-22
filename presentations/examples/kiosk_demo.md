---
title: Kiosk Demo
theme: nord
transition: fade
---

# Kiosk Mode Demo
<!-- auto_advance: 4s -->

Slides advance automatically with `--kiosk`.

- This slide waits **4 seconds** (`<!-- auto_advance: 4s -->`)
- The default interval is 15s; per-slide directives override it

---

# Default Interval
<!-- auto_advance: 6s -->

This slide overrides to **6 seconds**.

- `<!-- auto_advance: 6s -->` in the directives
- Supports `5`, `5s`, `1m30s`, `2m` formats

---

# Build Steps
<!-- auto_advance: 5s -->

Kiosk advances through **build steps** too.

- First item
<!-- pause -->
- Second item
<!-- pause -->
- Third item — then next slide

---

# Thank You
<!-- auto_advance: 8s -->

Run with:

```bash
ostendo --kiosk --kiosk-interval 15 kiosk_demo.md
```
