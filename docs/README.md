# Succinctly Documentation

Welcome to the succinctly documentation! This page helps you find what you need.

## Why Succinctly?

Succinctly uses **semi-indexing** to process JSON, YAML, and CSV/TSV files with dramatically less memory than traditional parsers:

| vs Traditional Parsers | Memory | Speed |
|------------------------|--------|-------|
| vs serde_json, simd-json | **18-46x less memory** | 3-5x faster |
| vs jq (JSON queries) | **5-25x less memory** | 1.2-6.3x faster |
| vs yq (YAML queries) | **similar memory** | 16-40x faster |

**How it works**: Instead of building a full DOM tree, succinctly builds a structural index (19-38% of the input for JSON, 37.5% for CSV/TSV, 50-70% for YAML; see [Index Size](architecture/semi-indexing.md#index-size)) and extracts values lazily only when accessed. This is ideal when queries touch a small fraction of the document.

See [architecture/semi-indexing.md](architecture/semi-indexing.md) for technical details, or [benchmarks/](benchmarks/) for full performance data.

---

## Quick Links by Audience

### First-Time Users
**Start here**: [Getting Started Guide](getting-started/)

Learn the basics:
- [Installation](getting-started/installation.md)
- [Quickstart Tutorial](getting-started/quickstart.md)
- [Common Examples](getting-started/examples.md)

### Library Users
**Using succinctly in your Rust project**:
- [API Guide](guides/api.md) - Comprehensive API reference with examples
- [CLI Guide](guides/cli.md) - Command-line tool reference

### Contributors
**Want to contribute?**
- [CONTRIBUTING.md](../CONTRIBUTING.md) - Start here
- [Developer Guide](guides/developer.md) - Codebase architecture and workflow
- [Release Guide](guides/release.md) - Release process (for maintainers)

### Performance Engineers
**Optimizing performance**:
- [Optimization Techniques](optimizations/) - 11 comprehensive guides
- [Quick Reference](optimizations/README.md#quick-reference) - One-page technique lookup table
- [Benchmarks](benchmarks/) - Performance comparisons vs other tools

### Researchers & Deep Divers
**Understanding internals**:
- [Architecture](architecture/) - Design decisions and core concepts
- [Architecture Decisions](adrs/) - ADRs: why key designs were chosen, and what was rejected
- [Parsing Implementation](parsing/) - JSON/YAML/DSV parser internals
- [Reference](reference/) - jq and yq language documentation, environment variables
- [Implementation Plans](plan/) - Feature planning documents

### AI-Assisted Development
- [CLAUDE.md](../CLAUDE.md) - Comprehensive guide for AI assistants
- [AGENTS.md](../AGENTS.md) - Shared guidance for Codex, Google Antigravity, and other `AGENTS.md`-compatible tools
- [Google Antigravity Guide](guides/antigravity.md) - Workspace hooks, skills, setup, and smoke validation for Antigravity (`agy` CLI and app)

---

## Documentation Structure

### [getting-started/](getting-started/)
Quick tutorials for new users. Start here if you've never used succinctly.

### [guides/](guides/)
Practical how-to documentation:
- API usage (api.md)
- CLI tool (cli.md)
- Development (developer.md)
- Releases (release.md)

### [architecture/](architecture/)
Design documentation:
- Core concepts (BitVec, BalancedParens, semi-indexing)
- Module structure
- Implementation decisions

### [adrs/](adrs/)
Architecture Decision Records:
- Core design choices (semi-indexing, PFSM JSON parser, YAML oracle)
- Rejected optimizations (why P2.6/P2.8/P3/P5/P6/P7/P8 were not adopted)
- Status-tracked, one decision per record

### [parsing/](parsing/)
Parser implementation details:
- JSON semi-indexing
- YAML parser with P0-P10 optimizations
- DSV (CSV/TSV) parsing

### [optimizations/](optimizations/)
Performance optimization techniques:
- 11 comprehensive technique guides
- Decision framework
- Successes AND failures documented

### [benchmarks/](benchmarks/)
Performance comparisons:
- vs jq (JSON queries)
- vs yq (YAML queries)
- vs Rust JSON parsers (serde_json, sonic-rs, simd-json)
- Cross-language parser comparisons
- DSV performance

### [plan/](plan/)
Implementation plans for major features (all implemented).

### [compliance/](compliance/)
Specification compliance documentation:
- [YAML 1.2](compliance/yaml/1.2.md) - type handling, Norway problem, booleans
- [YAML Known Limitations](compliance/yaml/limitations.md) - YAML Test Suite conformance, unsupported features, why validation is opt-in
- [jq Known Limitations](compliance/jq/limitations.md) - jq error-message conformance against pinned jq, and the behaviour gaps behind the rest

---

## Finding What You Need

**I want to...**

- **Install and try succinctly** -> [getting-started/](getting-started/)
- **Use BitVec or BalancedParens** -> [guides/api.md](guides/api.md)
- **Query JSON files** -> [guides/cli.md](guides/cli.md#jq-command)
- **Query YAML files** -> [guides/cli.md](guides/cli.md#yq-command)
- **Configure an environment variable** -> [reference/environment-variables.md](reference/environment-variables.md)
- **Understand YAML 1.2 type handling** -> [compliance/yaml/1.2.md](compliance/yaml/1.2.md)
- **Know what the YAML parser does not support** -> [compliance/yaml/limitations.md](compliance/yaml/limitations.md)
- **Know where jq error messages diverge** -> [compliance/jq/limitations.md](compliance/jq/limitations.md)
- **Understand how JSON indexing works** -> [parsing/json.md](parsing/json.md)
- **See YAML optimization journey** -> [parsing/yaml.md](parsing/yaml.md)
- **Learn SIMD techniques** -> [optimizations/simd.md](optimizations/simd.md)
- **Compare performance** -> [benchmarks/](benchmarks/)
- **Contribute code** -> [CONTRIBUTING.md](../CONTRIBUTING.md) + [guides/developer.md](guides/developer.md)
- **Release a new version** -> [guides/release.md](guides/release.md)
- **Understand why AVX-512 was rejected** -> [optimizations/history.md](optimizations/history.md)

---

## Contributing to Documentation

Found a typo or want to improve docs? See [CONTRIBUTING.md](../CONTRIBUTING.md).

Documentation follows these conventions:
- US spelling (optimize, not optimise)
- Breadcrumbs at top of nested docs
- Links use descriptive text (not "click here")
- Code examples are tested and runnable
