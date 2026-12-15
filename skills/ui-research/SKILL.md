---
name: ui-research
description: >
  Use when looking for UI patterns, components or interaction ideas. Searches
  open registries and adapts the idea to this repo's design system instead of
  installing a parallel UI library.
---

# UI research without design-system drift

The house control library is `@adem.rejeb/ui` (plus app-local primitives).
Use external registries for ideas and accessible patterns, not as a second
component system.

## Fast lookup

```bash
npx -y shadcn@latest search @shadcn --query "dialog" --json
npx -y shadcn@latest view button
npx -y shadcn@latest docs button
```

Useful open sources: [shadcn/ui](https://github.com/shadcn-ui/ui) (registry +
accessible primitives), [Radix UI](https://github.com/radix-ui/primitives)
(behavior), [Magic UI](https://github.com/magicuidesign/magicui) and
[Aceternity UI](https://ui.aceternity.com) (motion ideas),
[Origin UI](https://github.com/shadcn/originui) (composition).
Check the license before copying code. Prefer patterns and structure over
copying a visual style.

For current API details use the `library-docs` skill / Context7.

## Adaptation rules

- Inspect the existing component and token first; reuse `@adem.rejeb/ui`
  variants instead of adding Radix or shadcn as a dependency.
- Arabic-first surfaces: logical properties, RTL-safe icons, no hard-coded
  left/right.
- Preserve accessibility behavior (focus trap, keyboard, aria) when adapting.
- Keep one visual language; do not mix unrelated component aesthetics.
- On the web, open the actual rendered surface and verify it.
