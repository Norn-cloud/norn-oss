async function e(){return await(await fetch("/orders.json")).json()}async function r(o){return await fetch("/me.json?"+encodeURIComponent(o)),{confirmed:!0}}export{e as orderBook,r as trySample};
