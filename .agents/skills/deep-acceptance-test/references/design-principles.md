# Design Principles and Patterns

Review principles and patterns by their effect on correctness, change cost, testability, and operations. Do not judge them by stylistic purity. For each finding, cite the location, the principle involved, and a concrete consequence. Examples of consequences include a change that must be made in several places, a dependency that blocks an isolated test, a rule implemented twice that gives different results, or a class that no one can safely modify. A principle cited with no consequence is a suggestion, not a defect.

## Core principles

| Principle | Check | Typical evidence of a violation |
| --- | --- | --- |
| Single Responsibility (SRP) | Each module, class, or function has one reason to change | One service mixes validation, persistence, permission checks, and notification. Unrelated changes keep touching the same file |
| Open/Closed (OCP) | New variants are added by extension, not by editing a growing conditional | Every new type, channel, or rule adds another branch to the same `if`/`switch` in several places |
| Liskov Substitution (LSP) | Subtypes honor the base contract: inputs, outputs, exceptions, and side effects | An override throws "not supported", ignores parameters, or strengthens preconditions. Callers check concrete types |
| Interface Segregation (ISP) | Consumers depend only on the methods they use | Large interfaces force stub implementations. Clients are recompiled or redeployed for changes they do not use |
| Dependency Inversion (DIP) | Domain logic depends on abstractions. Infrastructure is injected | Business code constructs database, HTTP, cache, or clock clients directly, so it cannot be tested without them |
| Law of Demeter (LoD) | Code talks to its direct collaborators | Long chains such as `a.getB().getC().doX()` couple callers to internal structure |
| Composite Reuse (composition over inheritance) | Behavior is shared through composition where it varies independently | Deep inheritance trees. Base classes changed to fit one subclass |
| DRY, KISS, and YAGNI | Each rule has one implementation. Designs are as simple as current requirements allow | The same calculation or validation is copied with drift. Speculative layers or abstractions have a single implementation and no planned second one |
| High cohesion and low coupling | Module boundaries match domain boundaries. Dependencies point one way | Dependency cycles. One module writes another module's tables directly. Shared mutable global state |

Grade a principle violation alone at `S3`. If it has already produced a defect, such as two implementations of a rule disagreeing, grade that defect by its impact. Prioritize findings in T1 and T2 code from [Coverage analysis](coverage-analysis.md). A violation that makes critical logic untestable is a coverage risk as well.

## Design patterns

Check that a pattern solves a real, present problem and is implemented correctly. Flag missing patterns where their absence causes the evidence below. Also flag misuse, because over-engineering is a finding too.

| Problem signal | Pattern that usually fits | Check |
| --- | --- | --- |
| Branching on type, channel, or rule set that keeps growing | Strategy, with a registry or factory | Variants are registered in one place. Adding one does not require editing callers |
| A lifecycle with guarded transitions | State pattern or an explicit transition table | Illegal transitions are rejected in one place, and the table matches the design. See [Risk patterns](risk-patterns.md) `A3` |
| A fixed algorithm whose steps vary | Template Method or a pipeline | The invariant steps cannot be skipped by subclasses |
| Ordered, pluggable checks such as authentication, permission, validation, or rate limits | Chain of Responsibility or middleware | Order is explicit and tested. A short-circuit cannot skip mandatory checks |
| Third-party or legacy interfaces | Adapter, Anti-Corruption Layer, or Facade | Vendor types do not leak into domain code. The integration can be replaced in tests |
| Cross-cutting behavior such as caching, retries, metrics, or auditing | Decorator, proxy, or aspect | Wrapping order is defined. Retries wrap only idempotent operations |
| Reacting to domain changes in other modules | Observer or domain events | Event delivery semantics are documented. A failed listener does not silently lose the change |
| Data access | Repository and Unit of Work | Transaction boundaries are clear. Queries do not bypass data-permission filters. See [Access control](access-control.md) |
| Object creation with many variants or dependencies | Factory or Builder | Invalid objects cannot be constructed |

Distributed patterns are reviewed in [Distributed baseline](distributed-baseline.md): transactional outbox, saga, idempotency keys, distributed locks, circuit breakers, retry with backoff, and bulkheads.

**Common misuses to report:**

- A singleton or static field holding mutable business state. This breaks under concurrency and is wrong in a cluster, where each instance has its own copy.
- Abstractions with one implementation and no planned variation.
- Patterns applied by name but implemented incorrectly, such as an observer that swallows exceptions or a strategy selected by duplicated conditionals.
- Inheritance used only to share utility code.
