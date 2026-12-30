ObjC.import('AppKit')
function run([app]) {
    const file = app + '/Contents/Resources/AppIcon.icns'
    const image = $.NSImage.alloc.initWithContentsOfFile($(file))
    if (!image || image.isNil() || !image.valid)
        throw Error('Invalid icon at ' + file)
    if (!$.NSWorkspace.sharedWorkspace.setIconForFileOptions(image, $(app), 0))
        throw Error('Cannot set Finder icon on ' + app)
}
