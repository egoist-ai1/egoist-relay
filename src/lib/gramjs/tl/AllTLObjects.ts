import { Api } from '.';
import { buildLegacyConstructors, LAYER } from './apiHelpers';

const tlobjects: Record<number, any> = buildLegacyConstructors(Api);

for (const tl of Object.values(Api)) {
    if ('CONSTRUCTOR_ID' in tl) {
        tlobjects[tl.CONSTRUCTOR_ID] = tl;
    } else {
        for (const sub of Object.values(tl)) {
            tlobjects[sub.CONSTRUCTOR_ID] = sub;
        }
    }
}

export { LAYER, tlobjects };
