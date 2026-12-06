"""One check that needs something this machine does not have says Skip, and the runner prints it as skipped."""


class Skip(Exception):
    pass
