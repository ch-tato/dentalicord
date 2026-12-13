// <dc-odontogram>: interactive FDI dental chart (SVG). The chart itself is built in M3;
// this placeholder only registers the element so the build and type check run in CI.
// All visible text comes from the server (data attributes), never from this file.

export class DcOdontogram extends HTMLElement {
  static readonly tagName = "dc-odontogram";

  connectedCallback(): void {
    this.setAttribute("role", "group");
  }
}

if (!customElements.get(DcOdontogram.tagName)) {
  customElements.define(DcOdontogram.tagName, DcOdontogram);
}
