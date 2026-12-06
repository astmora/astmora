# Astmora Clients

Multi-platform client workspace:

- `app/`: Web workbench (React 19 + Vite 8 + Tailwind v4, dev port `:3000` proxying `/api` & `/ws` to `127.0.0.1:8000`) and Android native Kotlin/Compose app (`android/`)
- `desktop/`: Tauri desktop shell (`src-tauri/`)
- `cli/`: `astmora` terminal client (Ratatui TUI + daemon control over `/ws`)
