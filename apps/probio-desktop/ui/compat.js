/**
 * Stand-ins for browser features missing from the WebKit in macOS 12, the newest system older
 * Intel Macs can run. Loaded before everything else; does nothing on a newer system.
 */

if (!HTMLFormElement.prototype.requestSubmit) {
  HTMLFormElement.prototype.requestSubmit = function requestSubmit() {
    if (this.reportValidity()) this.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  };
}

if (!('inert' in HTMLElement.prototype)) {
  Object.defineProperty(HTMLElement.prototype, 'inert', {
    configurable: true,
    get() { return this.hasAttribute('inert'); },
    set(on) { this.toggleAttribute('inert', !!on); },
  });
  // Clicks are already stopped by the scrim over the page, so only the keyboard needs keeping out.
  document.addEventListener('focusin', (e) => {
    if (e.target.closest?.('[inert]')) document.getElementById('modal-card')?.focus({ preventScroll: true });
  });
}
