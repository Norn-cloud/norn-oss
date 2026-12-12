// <T ns="comment">comment</T>
const text = '<T ns="string">string</T>';
/* <T ns="block">block</T> */
function identity<T>(value: T) { return value }
const view = <T title='ns="poison" id="bad"' nsSuffix="suffix" ns="good" id="real">Hello</T>;
