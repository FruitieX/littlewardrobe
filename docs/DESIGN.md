# Little Wardrobe requirements and design

A family application for the children’s clothes, from purchase through daily use, storage, hand-me-downs and resale, with AI assistance for photo intake and sale preparation. This document records the requirements and the design decisions behind them; it describes intent, not progress (git history records what changed).

## Agreed requirements

- Build a working app, not only a product proposal.
- Family-only, mobile-friendly web app, installable as a PWA.
- English interface and Finnish sale listings.
- Self-host with configurable AI connections, including an OpenAI-compatible endpoint and the personal Hermes companion.
- Full scope: inventory, photo intake, configurable children, active rotation, storage, hand-me-downs, sale drafts, bundles and posting automation where feasible.
- Reachable only from the family’s private network (private ingress, no public gateway).

The working name is **Little Wardrobe**. Real child names, birthdays, sizes and inventory start empty and are configured through the app.

## Photo intake and AI review

The primary flow is take or choose a clothing photo, optionally attach a separate tag photo, request AI suggestions, review uncertain details, assign a child and storage location, then save. Support front, back, tag and detail photographs on the same inventory entry. Keep original photographs distinguishable from optional edited images.

AI suggests descriptive name, clothing category, visible brand, printed size and size system, color, material where readable, likely season and visible condition. Show field evidence and uncertainty. An unreadable size triggers a request for a tag photo or manual entry; do not infer size from garment proportions or child age. Condition from a photograph is provisional. Keep visible defects and allow the family to confirm wear, stains, pilling and repairs. Purchase price, purchase date and purchase source remain optional manual facts unless evidence is explicitly supplied. Do not invent provenance, authenticity, waterproof performance or home conditions.

Support manual intake when AI is disconnected or unavailable. Errors must preserve the draft and uploaded images. Photo upload and AI calls require connectivity; saved inventory edits use a persisted offline outbox. Initial support is JPEG, PNG and WebP, with clear limits; HEIC is a possible later enhancement rather than a promised first-release capability.

## Inventory and family model

Each garment has a unique ID, name, category, brand, printed size, size system, color, material, season, condition, defects, lifecycle status, current child, intended next child, storage location, optional purchase price/date/source, private notes, photographs and creation date.

Lifecycle states are in rotation, saved for later, ready to sell, reserved, sold, donated and keepsake. Child assignment is separate from lifecycle and location. Keep sold and donated records searchable rather than silently deleting history. Provide editable entries and guarded deletion. Hand-me-downs change the current child and rotation status explicitly.

Children have configurable names, optional birthdays, current clothing size, current EU shoe size and a visual color. Calculate age from the birthday. Support any practical family size; no hardcoded pair of children. Locations have a name and optional note, for example a drawer, attic box or daycare bag.

Provide searches and filters by child, status, category, size, season and location. Show rotation, stored and ready-to-sell counts. Explain suggestions for checking garments whose numeric labels fall below a child’s configured size; label fit as uncertain because brands vary. Compare like size systems only. Useful extensions include duplicate-item warnings, next-season coverage and QR labels for storage boxes, but they are not required for completion unless added to this plan explicitly.

## Sale preparation and tracking

Select one item or several items as a bundle, choose Tori or Vinted, then generate or manually create a Finnish title, description, total asking price and photo selection. Include known defects. Keep private child details out of generated listing context. Prices are unverified estimates unless a permitted, verifiable market-data integration actually supplies comparisons; never claim market research from a language-model guess.

Sale drafts are separate durable records that reference inventory items. Support draft, approved, listed and sold states, published listing URLs, actual sale price and sale date. Review size, confirmed condition, text, photos and price before approval. Changes to the approved content or relevant garment facts reset approval. Approval does not mean publication. Avoid listing the same item individually and in a live bundle on the same platform. Record sales and flag other listings of the sold items for removal to prevent double selling.

Provide copyable Finnish text, downloadable photographs and text, file sharing where the browser supports it, and links to the marketplace. Preserve a usable export path even if direct posting is unavailable.

Optional image assistance must edit an actual garment photograph, preserve shape, color, material and every visible defect, and require comparison against the original. Edited images stay separate. Never synthesize an idealized replacement garment for a factual sale listing. The current [Vinted catalogue rules](https://www.vinted.fi/catalog-rules), checked on 2026-10-01, require seller-taken photographs and state that image editing is not allowed. Therefore Vinted exports use originals only. The image-edit route is provider-dependent and must report unsupported capability honestly.

Investigate current Tori and Vinted posting interfaces and automation terms. Implement an approved posting integration only where a supported route is actually available. The acceptance requirement is a documented feasibility result and a reliable approved export workflow if personal-account posting is unsupported; do not invent an API, bypass account protections, or claim posting works without verification. If a permitted integration becomes available, require approval of the exact draft, idempotent publication and a stored result/link before marking it published.

## Architecture and access

Use TanStack Start/Router, React, TypeScript and accessible Radix dialogs for a calm clothing inventory. Use Rust, Tokio, Axum, SQLite and generated TypeScript API types.

Reuse authenticated household isolation, first-owner setup token, account recovery, expiring invitations, secure same-origin cookie sessions, encrypted AI credentials, private uploaded images, atomic operations, idempotency, guarded concurrent edits, SSE refresh and persisted offline changes. Keep API keys and companion credentials on the appropriate server/agent machine. Household state holds only garments, children, storage locations and sale drafts; unknown fields in older backups and queued offline changes are ignored rather than rejected, so data written before a removed feature still loads. Test clothing-specific input validation, household image ownership and malformed AI output.

Use a project-local locked Nix environment, npm and Cargo lockfiles. Package frontend and backend into a single unprivileged container with persistent data and health checks. Provide a private Gateway API HTTPRoute using the homelab’s private gateway, HTTPS for PWA/camera behavior, a single replica, suitable SQLite storage, and SOPS secret examples. Document installation, provider setup, invitation, backups, recovery and upgrade procedures.
