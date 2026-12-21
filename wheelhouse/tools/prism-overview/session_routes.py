"""Local output routing trial. Only the trusted launcher holds these objects.

A name locates an offer. Object identity identifies its current incarnation.
The owner supplies a read-only subscription factory for each output. Grants
are local references and never serialised or accepted from a remote peer.
"""
from dataclasses import dataclass, field


@dataclass(eq=False, frozen=True)
class Offer:
    name: str
    start: object


@dataclass(eq=False)
class Grant:
    source: Offer
    viewer: Offer
    requests: dict = field(default_factory=dict)
    attachment: object = None
    rate: int = 0

    def reconcile(self):
        rate = max(self.requests.values(), default=0)
        if rate == self.rate:
            return
        if not rate:
            self.attachment.cancel()
            self.attachment = None
        elif self.attachment is None:
            candidate = self.source.start()
            try:
                candidate.demand(rate)
            except Exception:
                candidate.cancel()
                raise
            self.attachment = candidate
        else:
            self.attachment.demand(rate)
        self.rate = rate


class Session:
    """Serial owner context. Check dependency edges before activating demand."""

    def __init__(self):
        self.offers = {}
        self.grants = set()

    def offer(self, name, start=None):
        if name in self.offers:
            raise ValueError('address still occupied')
        output = Offer(name, start)
        self.offers[name] = output
        return output

    def resolve(self, name):
        return self.offers.get(name)

    def current(self, output):
        return self.resolve(output.name) is output

    def approve(self, source, viewer):
        return self.approve_all([(source, viewer)])[0]

    def approve_all(self, routes):
        """Validate a whole set of output dependencies before publishing any grant."""
        edges = {(g.source, g.viewer) for g in self.grants}
        proposed = []
        for source, viewer in routes:
            if not self.current(source) or not self.current(viewer) or source.start is None:
                raise ValueError('source or viewer unavailable')
            if (source, viewer) in edges:
                raise ValueError('duplicate binding')
            # Dormant grants can resume without a new graph check.
            todo, seen = [viewer], set()
            while todo:
                cur = todo.pop()
                if cur is source:
                    raise ValueError('recursive capture')
                if cur not in seen:
                    seen.add(cur)
                    todo.extend(dst for src, dst in edges if src is cur)
            edges.add((source, viewer))
            proposed.append(Grant(source, viewer))
        self.grants.update(proposed)
        return proposed

    def request(self, grant, observer, rate):
        if grant not in self.grants:
            raise ValueError('retired grant')
        if not isinstance(rate, int) or rate < 0:
            raise ValueError('invalid rate')
        previous = grant.requests.copy()
        if rate:
            grant.requests[observer] = rate
        else:
            grant.requests.pop(observer, None)
        try:
            grant.reconcile()
        except Exception:
            grant.requests = previous
            raise
        return grant.attachment

    def revoke(self, grant):
        if grant in self.grants:
            self.grants.remove(grant)
            grant.requests.clear()
            grant.reconcile()

    def withdraw(self, output):
        if self.current(output):
            del self.offers[output.name]
            for grant in list(self.grants):
                if output in (grant.source, grant.viewer):
                    self.revoke(grant)
