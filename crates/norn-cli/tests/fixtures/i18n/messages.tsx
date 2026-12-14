// <T ns="comment">comment</T>
const text = '<T ns="string">string</T>';
/* <T ns="block">block</T> */
function identity<T>(value: T) { return value }
const nested = <div>Don't skip Hello<T ns={"nested"} id={'save'}>(Save)</T></div>;
const view = <T title='ns="poison" id="bad"' nsSuffix="suffix" ns="good" id="real">Hello</T>;
