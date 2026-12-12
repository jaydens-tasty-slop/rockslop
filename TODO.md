# TODO

## Players: one model each, and picking the right one (user, 2026-12-11)
- Models that look nothing alike can't share a 3D model (the YP4 family
  borrows the YP3's body today). Each board gets its own 3D model, drawn
  from photos of it.
- Players can't be told apart from what they look like. Then either:
  - detect them in stock's USB mode and reboot them into download mode
    from there (as the TS17 kick does), so rockslop tells the model
    itself; or
  - a short quiz with pictures, a minimal and obvious decision tree
    ("Does it have a touchscreen?" -> "Volume keys on the side?" -> ...),
    that ends at one model and its download-mode steps.
