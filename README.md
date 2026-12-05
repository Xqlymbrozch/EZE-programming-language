# 🌟 EZE Programming Language (v0.7.0)

> **"Code naturally. Program like writing plain English sentences with a full stop."**

[![Version](https://img.shields.io/badge/version-v0.7.0-blue.svg)](https://github.com/xbrozch/eze)
[![Language](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)
[![Compiler](https://img.shields.io/badge/backend-C%20%2F%20GCC-yellow.svg)]()
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows-green.svg)]()
[![License](https://img.shields.io/badge/license-MIT-purple.svg)](LICENSE)

---

## 📖 About EZE

**EZE** (pronounced *"Easy"*) is a modern, symbol-free, natural-language programming language created by **Arfan**.

Traditional programming languages force beginners and developers to memorize complex symbols, brackets, and semicolons (`{ }`, `( )`, `;`, `&&`, `||`, `==`). **EZE eliminates mandatory code symbols**, allowing you to write clean, human-readable instructions that read like everyday English sentences, ending each statement with a full stop (`.`).

Under the hood, EZE is powered by a high-performance **native Rust engine** paired with a **C/GCC standalone compiler** and a **Windows cross-compiler**.

---

## 👤 Creator & Author

- **Author & Lead Developer:** Arfan ([@xbrozch](https://github.com/xbrozch))
- **Project Repository:** [https://github.com/xbrozch/eze](https://github.com/xbrozch/eze)

---

## ✨ Features at a Glance

- **Natural English Syntax:** Zero mandatory symbols (`=`, `;`, `{ }`, `( )`) — write code with English words and a period (`.`).
- **Optional Quoted Strings:** Full support for `"..."` quotes for complex text, abbreviations (`"Dr. Arfan"`), and multi-line strings.
- **Strict BODMAS / PEMDAS Math:** Native operator precedence with decimals (`point`), negative numbers (`minus`), and grouping (`group ... ungroup`).
- **Complete Language Core:** Functions (`Define / Call`), Modules (`Use`), Lists, Nested Objects, Dynamic Keys (`keys of`), and Typed Error Handling (`Try / On file|math|net error`).
- **Built-in HTTP Web Server:** Deploy interactive web servers directly in EZE using plain English statements.
- **Internet Client & Two-way JSON:** Fetch live REST APIs from the web (`Fetch site ...`) and serialize/deserialize JSON with zero external packages.
- **2D & 3D Game Engines:**
  - **2D Platformer Engine:** Physics, gravity, moving platforms, walking enemies, camera scrolling, and sprite rendering.
  - **3D Perspective Engine:** Real 3D camera rotation, depth-sorting, face shading, near-plane clipping, and 3D primitives (`Draw box`).
- **Standalone Binary Compilation:** Compile your `.eze` code into independent Linux executables (`eze build`) or Windows executables (`eze build-win`) with a built-in **Mark-and-Sweep Garbage Collector**!

---

## 🛠️ Architecture

```text
[ .eze Source Code ]
        │
        ▼
   [ Lexer.rs ]        ── Tokenizes words, numbers, quoted strings & periods
        │
        ▼
   [ Parser.rs ]       ── Builds the Abstract Syntax Tree (AST)
        │
   ┌────┴──────────────────────────┐
   ▼                               ▼
[ Native Interpreter ]     [ Native C / GCC Compiler ]
• Multi-line REPL          • Linux Standalone Executable (ELF)
• Real-time 2D/3D Engine   • Windows Standalone App (.exe)
• Built-in Web Server      • Built-in Garbage Collector (GC)
```

---

## 🚀 Quick Syntax Showcase

### 1. Variables, Decimals & BODMAS Math
```text
Say "Welcome to EZE Language!".
Set base_price to 10 point 5.
Set total to group base_price plus 5 ungroup times 2.
Show total.
```

### 2. Control Flow & Functions
```text
Define check_score with score.
    If score is greater than 79 then.
        Give back "Grade A Plus".
    Otherwise if score is greater than 49 then.
        Give back "Passed".
    Otherwise.
        Give back "Failed".
    End if.
End function.

Call check_score with 85 into result.
Show result.
```

### 3. Lists, Objects & JSON
```text
Create list fruits with "Apple" and "Mango" and "Banana".
Create object student.
Set name of student to "Arfan".
Set grades of student to fruits.

Make json from student into json_data.
Show json_data.
```

### 4. Internet API Client (Fetch)
```text
Try.
    Fetch site jsonplaceholder typicode com path todos 1 into raw_data.
    Parse json raw_data into todo_item.
    Show title of todo_item.
On net error.
    Say "Network connection failed!".
End try.
```

### 5. Instant Web Server
```text
Define home_page.
    Give back "Hello from EZE Native Web Server!".
End function.

Start server on port 8080 using home_page.
```

---

## 🎮 Flagship Built-in Games & Projects

EZE comes with a variety of complete, production-grade games written entirely in the language:

| Project | Type | Description |
| :--- | :--- | :--- |
| **`mario_100.eze`** | 2D Game | Full 100-level platformer with account login/register, password hashing, 4 distinct worlds, level select, and boss battles! |
| **`starfire_3d.eze`** | 3D Game | High-speed 3D sci-fi highway racer with steering, jumps, obstacle dodging, energy cores, and 3D depth-sorting! |
| **`eze_3d_quest.eze`** | 3D Game | Third-person 3D adventure featuring follow camera, gravity, and gem collection in a 3D arena. |
| **`galaxy_odyssey.eze`**| 2D Game | Space arcade game with upgrades, combo multipliers, in-game shop, and save/load systems. |
| **`calc_gui.eze`** | Desktop GUI | Modern dark-mode calculator desktop application with live event handlers. |

---

## 💻 CLI & Tooling Guide

```bash
# Start the Interactive Multi-line REPL
eze

# Run an EZE program
eze mario_100.eze

# Compile to a standalone Linux executable (runs without EZE installed)
eze build mario_100.eze mario_game
./mario_game

# Cross-compile to a standalone Windows .exe from Linux
eze build-win mario_100.eze
# Generates mario_100.exe

# Run the automated language test suite
python3 tests/run_tests.py

# Check version
eze --version
```

---

## 📦 Installation

### From Source (Linux & macOS)

Prerequisites: [Rust & Cargo](https://rustup.rs/) (and `gcc` for compiling standalone binaries).

```bash
# Clone the repository
git clone https://github.com/xbrozch/eze.git
cd eze

# Build the release binary
cargo build --release

# Install globally to your path
mkdir -p ~/.local/bin
cp target/release/eze ~/.local/bin/eze
```

### Linux Mint / Ubuntu (.deb Package)
Download the `.deb` package from [Releases](https://github.com/xbrozch/eze/releases) and double-click to install, or run:
```bash
sudo dpkg -i eze_0.6.0_amd64.deb
```

---

## 🧩 VS Code Extension

EZE includes an official VS Code extension featuring full syntax highlighting, semantic colors, code snippets, and keyboard build tasks (`Ctrl + Shift + B` to run any `.eze` file directly inside the editor).

The extension source is located in the [`vscode-eze/`](./vscode-eze) folder.

---

## 📄 License

This project is open-source and available under the [MIT License](LICENSE).

---

<p align="center">
  Crafted with passion by <strong>Arfan</strong> • Dedicated to making programming accessible to everyone.
</p>
