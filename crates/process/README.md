# lazyrig-process

`Group`: every process that a child started, as one. Dropped, it kills them all, so a command or a server never outlives
its owner, also after a panic. The child must start with `process_group(0)`.
