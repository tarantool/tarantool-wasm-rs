"""Python guest API and standard-library ports for Tarantool-Wasm-Rs."""
from .runtime import install

__version__ = "0.2.0"
__all__ = ["install", "freeze_packages"]


def freeze_packages(*names):
    """Freeze portable package sources for dynamic imports in the component."""
    from .runtime.freeze_packages import freeze_packages as freeze
    return freeze(*names)
