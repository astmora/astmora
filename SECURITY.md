# Security Policy

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report security issues privately using GitHub's **Private vulnerability reporting** feature in the Security tab of this repository.

Please include:
- A clear description of the vulnerability and affected component(s)
- Minimal steps to reproduce or a proof-of-concept
- Potential impact and any suggested remediation

We will acknowledge receipt and work with you on a coordinated fix and disclosure.

## Security Design Principles

- **Local-first & zero hardcoded telemetry/servers**: No hardcoded remote Hub or release server endpoints; external services are strictly opt-in via configuration.
- **OS-level sandboxing**: Tool execution supports Linux Landlock, macOS Seatbelt, and Windows Job Objects.
- **Zero-trust plugins**: All installed plugins are statically scanned and tree-hashed (`SHA-256`) prior to loading.
