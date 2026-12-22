---
name: libmogrix_compat.so needs its own SRPM/RPM
description: Evaluate packaging libmogrix_compat.so as a core bootstrap RPM instead of manual build+deploy
type: project
---

libmogrix_compat.so is currently built manually (irix-cc -shared) and deployed to staging by hand.
It should be evaluated for packaging as its own SRPM/RPM and included as a core bootstrap package.

**Why:** Every bundle depends on it (preloaded via _RLDN32_LIST). Missing it from staging
silently breaks ALL bundles — dmenu, milkytracker, dillo all failed because it wasn't deployed
after the prefix migration. A proper RPM would be staged automatically like any other package.

**How to apply:** When setting up bootstrap or rebuilding, ensure libmogrix_compat.so is treated
as a foundational dependency. Evaluate: create-srpm + spec for it, add to build_after: none,
include in bootstrap tarball.
