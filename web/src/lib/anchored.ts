/** Tells a list or menu of the class `anchored` (app.css) how tall it is with
 * all of it showing, or may get at most. */
export function measure(list: HTMLElement, most = Infinity) {
	list.style.removeProperty('--tallest');
	const height = list.scrollHeight + list.offsetHeight - list.clientHeight;
	list.style.setProperty('--tallest', `${Math.min(height, most)}px`);
}
