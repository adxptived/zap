[Code]
const EnvironmentKey = 'Environment';

procedure EnvAddPath(Path: string);
var
    Paths: string;
begin
    if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Paths) then begin
        { An unreadable PATH is not an empty one: never overwrite it. }
        if RegValueExists(HKEY_CURRENT_USER, EnvironmentKey, 'Path') then begin
            Log('PATH exists but could not be read; left unchanged');
            exit;
        end;
        Paths := '';
    end;

    if Pos(';' + Uppercase(Path) + ';', ';' + Uppercase(Paths) + ';') > 0 then exit;

    { No leading ';' on an empty PATH, no ';;' after a trailing one. }
    if (Paths <> '') and (Paths[Length(Paths)] <> ';') then
        Paths := Paths + ';';
    Paths := Paths + Path;

    if RegWriteStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Paths)
    then Log(Format('The [%s] added to PATH: [%s]', [Path, Paths]))
    else Log(Format('Error while adding the [%s] to PATH: [%s]', [Path, Paths]));
end;

procedure EnvRemovePath(Path: string);
var
    Paths: string;
    P: Integer;
begin
    if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Paths) then
        exit;

    { P indexes the ';'-padded copy: the entry starts at Paths[P]. }
    P := Pos(';' + Uppercase(Path) + ';', ';' + Uppercase(Paths) + ';');
    if P = 0 then exit;

    if P = 1 then
        { First entry: remove it with the separator that follows it. }
        Delete(Paths, 1, Length(Path) + 1)
    else
        { Later entry: remove the separator before it and the entry. }
        Delete(Paths, P - 1, Length(Path) + 1);

    if RegWriteStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Paths)
    then Log(Format('The [%s] removed from PATH: [%s]', [Path, Paths]))
    else Log(Format('Error while removing the [%s] from PATH: [%s]', [Path, Paths]));
end;