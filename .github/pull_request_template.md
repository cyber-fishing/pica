## Summary

Closes #<!-- issue number -->

- <!-- key change 1 -->
- <!-- key change 2 -->

## Crate & Boundary Impact

- Crates touched: <!-- e.g. pica-ui, pica-workbench -->
- Impact on CST incremental equivalence, typed `BufferOffset` coordinates, lossless save, or zero-overlap layout: <!-- None / explain -->

## Documentation & Release Parity

- [ ] Updated `docs/feature-status.zh-CN.md` (if user-visible behavior changed)
- [ ] Updated `README.md` and bilingual `website/` docs (if headline features, CLI commands, or settings changed)
- [ ] Regenerated `skills/pica/SKILL.md` (if CLI commands/schemas changed)
- [ ] OR added the `no-docs-needed` label (purely internal refactor/fix/CI change)

## Verification

- [ ] `bash scripts/check.sh` (or relevant subset + CI)
- [ ] `python3 -I scripts/check_docs_parity.py`
- [ ] `python3 -I scripts/check_skill_version.py`
- [ ] GPU visual check (`python3 scripts/pica-visual-check.py --build`) if UI/layout changed

## Governance / Anti-Collusion Review

- [ ] No changes to canonical state-graph topology, `observe()` projections, ratchet baselines, or safety invariants (if changed, explicitly explain why and request human confirmation)
