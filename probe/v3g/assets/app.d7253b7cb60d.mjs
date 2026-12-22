export function bind(__exactNativeCall){
var __exactApp=(()=>{var a=Object.defineProperty;var c=Object.getOwnPropertyDescriptor;var d=Object.getOwnPropertyNames;var u=Object.prototype.hasOwnProperty;var p=(r,e)=>{for(var n in e)a(r,n,{get:e[n],enumerable:!0})},m=(r,e,n,i)=>{if(e&&typeof e=="object"||typeof e=="function")for(let t of d(e))!u.call(r,t)&&t!==n&&a(r,t,{get:()=>e[t],enumerable:!(i=c(e,t))||i.enumerable});return r};var y=r=>m(a({},"__esModule",{value:!0}),r);var w={};p(w,{orderBook:()=>f,orderTable:()=>x,trySample:()=>h});function o(r,e){let n=r.indexOf("#");return __exactNativeCall(r.slice(0,n),r.slice(n+1),e)}function s(){return o("local/data#orderBook",{})}function l(r){return o("local/data#orderTable",r)}function g(r){return o("local/data#trySample",r)}async function f(){return await s()}async function x(r,e,n,i,t,b){return await l({page:r,term:e,sorted:n,falling:i,limit:t,more:b})}async function h(r){return await g({id:r})}return y(w);})();

return __exactApp;
}
