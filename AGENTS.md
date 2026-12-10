# Little Wardrobe agent notes

- [docs/DESIGN.md](docs/DESIGN.md) holds the requirements and design decisions; read it before changing behaviour, and edit it in place when a decision changes. Don't add progress logs, test counts or deployment records anywhere in the repo: git history records what changed.
- Run everything in the locked Nix environment (`nix develop --command ...`). The checks CI runs are listed in the README.
- Invariants: household isolation, private images, AI provider credentials encrypted on the server, guarded offline changes, and AI drafts that an adult reviews before anything is saved or approved. Vinted exports use original photos only.
- Test shared-state changes with the two-device production browser suite (`npm run test:production`).
- `deploy/kubernetes` is a generic example and must stay private-gateway only. The live deployment is managed in FruitieX/homelab and is updated automatically from `main`.
- The backend and frontend still contain shopping-list code inherited from LittleCupboard (`model.rs` operations, `seed.json`, `src/lib/shopping.ts`, `meal-shopping.ts`, `catalog.ts`); don't build on it.
