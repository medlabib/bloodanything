import assert from "node:assert/strict";
import {isAllowed} from "./filter.mjs";
for (const x of [-2147483648,-1,0,1,2147483647,-0,NaN,0.5,"2",true]) {
    for (const y of [-1,0,1,3,2147483647,2147483648,"3",false]) {
        assert.ok(Object.is(isAllowed(x,y), x >= 0 && x <= y));
    }
}
