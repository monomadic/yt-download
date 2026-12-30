ObjC.import('AppKit')
function run([app]) {
    const target = $(app).stringByResolvingSymlinksInPath.js
    const running = $.NSWorkspace.sharedWorkspace.runningApplications
    for (let i = 0; i < running.count; i++) {
        const url = running.objectAtIndex(i).bundleURL
        if (url && !url.isNil() && url.path.stringByResolvingSymlinksInPath.js === target)
            throw Error('Quit ' + app + ' first')
    }
}
